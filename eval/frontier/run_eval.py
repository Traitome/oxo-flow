#!/usr/bin/env python3
"""AI generation benchmark for oxo-flow (issue #342 / proposal P6).

Measures the quality/cost frontier of the AI pipeline-generation paths
against the engine's three deterministic static gates:

    oxo-flow validate --json   (structure, DAG, wildcard syntax)
    oxo-flow dry-run  --json   (expansion preview, resource audit)
    oxo-flow lint     --json   (best practices)

Variants (pre-registered matched three-arm ablation, plan:109-111)
    unconstrained   Arm A: direct single-shot LLM generation, no compiler or
                    contract feedback - the prompt-axis floor, not a product
                    path. Named `minimal` before #948 P2-4 and `naive-prompt`
                    before #1315; it is a bare prompt baseline.
    syntax-only     Arm B: PipelineGenAgent (rich prompt + knowledge tools +
                    tool-calling loop) with TOML/DAG syntax + structural
                    feedback only. BioTypes (`TYPE-*`), scientific preflight
                    (`SCI-*`) and deep-check (`D00*`) feedback are DISABLED
                    (the engine's `--ai-contract-feedback` flag is omitted).
    full-contract   Arm C: PipelineGenAgent with blocking BioTypes
                    (`TYPE-*`) + scientific_preflight (`SCI-*`) +
                    deep_check (`D00*`) feedback ENABLED (the engine is
                    invoked with `--ai-contract-feedback`). Advisory
                    findings (D003/D004 warnings, TYPE-008/009/010,
                    operational SCI advisories) are not fed back
                    (issue #1445 L3c).

Arms B and C share the same engine path (`oxo-flow template --ai`); they differ
by an actual feedback toggle (`--ai-contract-feedback`), never by a label.

Success is judged by deterministic, cumulative layers (never by an LLM
judge), so the numbers are cheap and the judging is reproducible:

    (a) gates only        all three static gates exit 0
    (b) gates + fidelity  (a) AND every `requires` entry is named in the
                          artifact (normalized, boundary-aware text match)
    (c) gates + fidelity  (b) AND no `forbids` entry is named (the narrow
        + method guard    per-intent wrong-method guard; v2)
    (d) gates + fidelity  (c) AND every declared `method_steps` entry has
        + method steps    at least one of its `any_of` spellings named in
        + method guard    the artifact (v3)

Layer (c) is the primary success outcome for intent set v2. Layer (d) is
the intended primary outcome for intent set v3, whose intents add an
optional `method_steps` list of `{id, description, any_of, reason}`
entries; a fixture that declares no method steps (v1/v2) has layer (d)
equal to layer (c) by construction. Every layer is a deterministic text
proxy: a comment or an `echo` that names a tool/method satisfies it, so
the judge certifies named-tool/method presence, NOT that a step is
executed or that the method is scientifically correct. See README.md
"Judging semantics" and the negative-control corpus under
`negative_controls/`.

The unconstrained arm is pinned to temperature 0 where the provider honors
it but is not fully reproducible across providers/runs (the syntax-only /
full-contract arms inherit the engine's [ai] temperature config, unset =
provider default). Token usage comes from the AI session archives
(syntax-only / full-contract) or the provider response (unconstrained);
cost is derived from a configurable price table.

Usage
    # pilot: all intents, all three arms, the model configured in the env
    python3 run_eval.py

    # historical v1 fixture (the frozen 2026-11-28 campaign intent set)
    python3 run_eval.py --intents-version v1

    # subset, specific models, custom output dir
    python3 run_eval.py --filter rnaseq-star,atacseq \
        --models deepseek-chat --out results/pilot2

The default intent set is v2 (`intents-v2.json`), which corrects the
independent post-hoc audit findings; `intents.json` remains the frozen v1
fixture. Vague intents are reported on their own row and excluded from tier
aggregates and the primary paired tests. New campaigns should pin
`--order interleaved` so a provider outage cannot remove one arm's
contiguous tail.

Credentials are read from the environment (ANTHROPIC_BASE_URL /
ANTHROPIC_AUTH_TOKEN / ANTHROPIC_MODEL), from the dedicated
~/.oxo-flow/ai_config.json, or from a pinned source with --creds-from
(auto|env|config; never from shell rc files; values are never printed).
A campaign that must not spend an ambient agent token pins
--creds-from config. Arm A speaks the Anthropic Messages protocol for a
claude provider and an OpenAI-compatible chat-completions protocol for
openai/deepseek/ollama; --arm-a-protocol can pin either explicitly. The
bare Arm A prompt itself is unchanged by the protocol switch. Since
OPT-12 (#1520) every arm runs the SAME frozen output budget
(``frozen_output_budget()`` — the historical 8192-for-Arm-A asymmetry is
removed), and each arm's temperature is a declared constant: Arm A pins 0,
Arms B/C inherit the provider default.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "scripts"))
import common  # noqa: E402

# Frozen intent-set fixtures. v2 corrects the independent post-hoc audit
# findings and is the default for new campaigns; v1 is the historical
# fixture used by the 2026-11-28 campaign and must not be rewritten.
INTENT_SETS = {
    "v1": HERE / "intents.json",
    "v2": HERE / "intents-v2.json",
}
DEFAULT_INTENT_VERSION = "v2"
TIERS = ("easy", "medium", "hard")

# Canonical `requires` spellings. A contract test pins every v2
# alternative to this set so package/executable drift cannot re-enter the
# fixture. The v3 union (independent v3 intent audit §4.D1, computed from
# the audited v3 fixture's literal `requires` spellings) is merged in
# rather than replacing v2's names, so both frozen fixtures validate
# against one registry. `TOOL_ALIASES` maps a canonical requirement to
# other spellings a correct workflow may use; the fidelity check accepts
# both directions.
CANONICAL_REQUIRED_TOOLS = frozenset({
    "amrfinder", "batchelor", "baysor", "bbduk", "bcftools", "bedtools",
    "bismark", "bowtie", "bowtie2", "bracken", "busco", "bwa", "bwa-mem2",
    "bwameth", "cellranger", "cellranger-arc", "centrifuge", "checkm",
    "chopper", "clair3", "cnvkit", "cooler", "cutadapt", "dada2",
    "deeptools", "deepvariant", "deseq2", "diffbind", "fastp",
    "fastq-screen", "fastqc", "featurecounts", "filtlong", "flye",
    "freebayes", "gatk", "genrich", "glimpse2", "hifiasm", "hisat2",
    "humann", "juicer", "kallisto", "kraken2", "krona", "macs2", "macs3",
    "manta", "maxbin2", "medaka", "megahit", "metaphlan", "methyldackel",
    "methylkit", "minimap2", "mirdeep2", "mothur", "multiqc", "nanoplot",
    "nanostat", "pairix", "pairtools", "pbsv", "picard", "prodigal",
    "purge_dups", "quast", "rctd", "rmats", "rsem", "salmon", "samtools",
    "scanpy", "scater", "scdblfinder", "scran", "seacr", "seurat",
    "shapeit5", "sicer2", "signac", "sniffles2", "snpeff", "sortmerna",
    "spaceranger", "spades", "squidpy", "star", "star-fusion", "strelka2",
    "stringtie", "tobias", "trim-galore", "trimmomatic", "unicycler",
    "varscan", "vep", "vsearch", "whatshap",
})
TOOL_ALIASES = {
    "featurecounts": ("subread",),
    "deeptools": ("bamcoverage",),
    "krona": ("ktimporttaxonomy",),
    "rctd": ("spacexr",),
    # Packaged tool vs executable/distribution name: a correct workflow may
    # name only the executable (Strelka2's configure script, Manta's config
    # script, and Sniffles2's `sniffles` binary).
    "strelka2": ("strelka", "configurestrelkasomaticworkflow"),
    "manta": ("configmanta",),
    "sniffles2": ("sniffles",),
    # Sub-tool names that are embedded in a longer alphanumeric token; the
    # boundary-aware matcher deliberately does not match `star` inside
    # `STARsolo` or `humann` inside `HUMAnN3` by prefix, so these are
    # explicit aliases.
    "star": ("starsolo",),
    "humann": ("humann3",),
    "metaphlan": ("metaphlan4",),
    "spaceranger": ("space ranger",),
    "cellranger-arc": ("cell ranger arc",),
    # v3 aliases (independent v3 intent audit §4.C8 / §4.D2). These are the
    # packaged/executable spellings an artifact may legitimately use for a
    # canonical `requires` name: the bisulfite aligner's conda package
    # (`bwa-meth`; its executable `bwameth.py` already matches the canonical
    # spelling), Cell Ranger as two words, SICER2's `sicer` executable, and
    # MaxBin2's `run_MaxBin.pl` script. The separator-flexible matcher covers
    # `run_MaxBin.pl` from the `run_maxbin` alias. `bwameth` is NOT satisfied
    # by plain `bwa` (a distinct token), and the `bwa` forbids guard keeps
    # its documented `bwa-meth` compound exception (FORBID_COMPOUND_SUFFIXES).
    "bwameth": ("bwa-meth",),
    "cellranger": ("cell ranger",),
    "sicer2": ("sicer",),
    "maxbin2": ("run_maxbin", "run_maxbin.pl"),
}

# Documented compound names a forbidden token must NOT match: the legitimate
# alternative's name is the forbidden token plus one of these suffixes,
# joined by a non-alphanumeric separator (`bwa-meth`, `bwa meth`). `bwa-meth`
# is a bisulfite-aware aligner (executable `bwameth.py`), not the BWA aligner,
# so the WGBS guard must not fire on the package/environment spelling.
FORBID_COMPOUND_SUFFIXES = {
    "bwa": ("meth",),
}

# Documented compound names a REQUIRED tool must NOT match (the fidelity
# counterpart of FORBID_COMPOUND_SUFFIXES). Cell Ranger ARC is a distinct
# multiome product from the scRNA-seq Cell Ranger requirement, so
# `cellranger`/`cell ranger` must not be satisfied by `cellranger-arc` or
# `Cell Ranger ARC` text. The exclusion is one-directional: the ARC tool
# remains its own canonical requirement (v2's scATAC intent requires it).
REQUIRE_COMPOUND_SUFFIXES = {
    "cellranger": ("arc",),
}

# USD per 1M tokens. Defaults mirror the repo's own cost constant
# (crates/oxo-flow-ai/src/types.rs: deepseek-v4-pro 0.28 in / 1.10 out,
# pricing as of 2026-08). Add per-model overrides here as needed.
# GLM/Qwen: official z.ai / Alibaba DashScope list prices (2026-09).
PRICE_PER_MTOK = {
    "GLM": (0.60, 2.20),
    "Qwen": (0.50, 2.00),
    "*": (0.28, 1.10),
}

NAIVE_SYSTEM = """You are a bioinformatics pipeline expert. Generate valid .oxoflow TOML configurations.

Intent: {intent}

Rules:
1. Output TOML in ```toml code fences
2. Use well-known bioinformatics tools with correct command-line syntax
3. Include [workflow] section with name, version, description
4. Define rules with name, shell, inputs, outputs, depends
5. Use {{sample}} wildcard for sample-varying paths
6. Specify conda environment for each rule when possible
7. Include resource hints (threads, memory) in [resources] section"""

CFG_PATH = Path.home() / ".oxo-flow" / "ai_config.json"
ANTHROPIC_CREDS_KEYS = ("ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "ANTHROPIC_MODEL")

# Provider kinds the harness can drive on both generation paths. `claude`
# speaks the Anthropic Messages protocol; the other three expose an
# OpenAI-compatible chat-completions endpoint (DeepSeek natively, Ollama via
# its /v1 bridge).
PROVIDER_KINDS = ("claude", "openai", "deepseek", "ollama")

# Ambient provider credentials that must never leak into a campaign child
# process (issue #1395): a host can export an unrelated coding agent's own
# token, and a campaign must spend only the resolved oxo-flow provider.
AMBIENT_CREDENTIAL_VARS = (
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_MODEL",
    "CLAUDE_API_KEY",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_MODEL",
    "DEEPSEEK_API_KEY",
    "DEEPSEEK_BASE_URL",
    "OLLAMA_HOST",
    "OLLAMA_MODEL",
    "OXO_FLOW_AI_API_KEY",
    "OXO_FLOW_AI_API_URL",
    "OXO_FLOW_AI_MODEL",
)


def _credentials_from_env() -> dict[str, str]:
    """The legacy ANTHROPIC_* environment tier (Claude Messages protocol)."""
    missing = [k for k in ANTHROPIC_CREDS_KEYS if not os.environ.get(k)]
    if missing:
        sys.exit(f"missing credentials: {', '.join(missing)} (env or {CFG_PATH})")
    return {
        "provider": "claude",
        "api_key": os.environ["ANTHROPIC_AUTH_TOKEN"],
        "api_url": os.environ["ANTHROPIC_BASE_URL"],
        "model": os.environ["ANTHROPIC_MODEL"],
    }


def _credentials_from_config() -> dict[str, str]:
    """The operator's persisted oxo-flow provider (~/.oxo-flow/ai_config.json).

    This is the same file the CLI resolves when no provider env tier is set;
    it is authoritative for a campaign that must not spend the host shell's
    unrelated credentials. Values are never printed.
    """
    if not CFG_PATH.exists():
        sys.exit(f"missing credentials: {CFG_PATH} does not exist")
    try:
        cfg = json.loads(CFG_PATH.read_text())
    except json.JSONDecodeError as exc:
        sys.exit(f"cannot parse {CFG_PATH}: {exc}")
    if not isinstance(cfg, dict):
        sys.exit(f"cannot use {CFG_PATH}: expected a JSON object")
    provider = str(cfg.get("provider") or "").strip().lower()
    if provider not in PROVIDER_KINDS:
        sys.exit(
            f"{CFG_PATH}: provider {provider!r} is not one of "
            f"{', '.join(PROVIDER_KINDS)}"
        )
    creds = {
        "provider": provider,
        "api_key": str(cfg.get("api_key") or "").strip(),
        "api_url": str(cfg.get("api_url") or "").strip(),
        "model": str(cfg.get("model") or "").strip(),
    }
    missing = [key for key in ("api_key", "api_url", "model") if not creds[key]]
    if missing:
        sys.exit(f"{CFG_PATH}: missing {', '.join(missing)}")
    return creds


def load_credentials(source: str = "auto") -> dict[str, str]:
    """Resolve provider identity, endpoint, and model.

    ``source``:
      - ``env`` — the legacy ANTHROPIC_* environment tier.
      - ``config`` — the operator's persisted oxo-flow provider. A governed
        campaign uses this so an ambient agent token cannot be spent.
      - ``auto`` — env first, then config (the historical precedence).

    Returns ``{provider, api_key, api_url, model}``. No shell-rc harvesting
    (#948 P3-12): sourcing a user's dotfile from an eval script pulls every
    exported secret into the process.
    """
    if source == "env":
        return _credentials_from_env()
    if source == "config":
        return _credentials_from_config()
    if source != "auto":
        sys.exit(f"unknown credential source: {source}")
    try:
        return _credentials_from_env()
    except SystemExit:
        return _credentials_from_config()


def find_binary() -> str:
    """Shared discovery (common.find_engine_binary); kept as an alias for rejudge.py."""
    try:
        return common.find_engine_binary()
    except FileNotFoundError as exc:
        sys.exit(str(exc))


def extract_toml(text: str) -> str | None:
    """Mirror of chat/service.rs extract_toml_from_response."""
    if "```toml" in text:
        block = text.split("```toml", 1)[1]
        if "```" in block:
            content = block.split("```", 1)[0].strip()
            if content:
                return content
    if "```" in text:
        block = text.split("```", 1)[1]
        if "```" in block:
            content = block.split("```", 1)[0].strip()
            if "[workflow]" in content:
                return content
    if "[workflow]" in text:
        return text[text.index("[workflow]"):].strip()
    return None


def _tool_name_pattern(
    name: str, not_followed_by: tuple[str, ...] = ()
) -> str | None:
    """Regex fragment for one tool spelling, with word boundaries.

    Case and separators inside a name are flexible (`fastq-screen`,
    `fastq_screen`, `FastQ Screen`; `bismark` inside
    `bismark_genome_preparation`), but the pattern never splices two
    separate alphanumeric tokens: `fast processing` does not contain
    `fastp`, and `first array` does not contain `star`.

    ``not_followed_by`` lists documented compound suffixes that make the
    matched token a different, legitimate tool (the method guard passes
    ``("meth",)`` for ``bwa`` so `bwa-meth`/`bwa meth` is not read as the
    BWA aligner). Each suffix must be separated by a non-alphanumeric and
    must not itself continue into a longer token.
    """
    chunks = re.findall(r"[a-z0-9]+", name.lower())
    if not chunks:
        return None
    body = r"[^a-z0-9]+".join(re.escape(chunk) for chunk in chunks)
    pattern = rf"(?<![a-z0-9]){body}(?![a-z0-9])"
    for suffix in not_followed_by:
        suffix_chunks = re.findall(r"[a-z0-9]+", suffix.lower())
        if not suffix_chunks:
            continue
        suffix_body = r"[^a-z0-9]+".join(
            re.escape(chunk) for chunk in suffix_chunks
        )
        pattern += rf"(?!(?:[^a-z0-9]+){suffix_body}(?![a-z0-9]))"
    return pattern


def _canonical_requirement_name(name: str) -> str:
    """Map an accepted alias to its canonical requirement spelling."""
    key = name.strip().lower()
    for canonical, aliases in TOOL_ALIASES.items():
        if key in (alias.lower() for alias in aliases):
            return canonical
    return key


def _equivalent_requirement_names(name: str) -> set[str]:
    """A requirement spelling plus its documented aliases (raw spellings)."""
    key = name.strip().lower()
    names = {key}
    names.update(alias.lower() for alias in TOOL_ALIASES.get(key, ()))
    canonical = _canonical_requirement_name(key)
    if canonical != key:
        names.add(canonical)
        names.update(alias.lower() for alias in TOOL_ALIASES.get(canonical, ()))
    return {value for value in names if value}


def requirement_alternatives(group: str) -> set[str]:
    """All spellings accepted for one `requires` entry.

    An entry may carry `|` alternates (e.g. `picard|gatk` for
    MarkDuplicates, which GATK4 absorbed).
    """
    alternatives: set[str] = set()
    for part in group.split("|"):
        if part.strip():
            alternatives |= _equivalent_requirement_names(part)
    return alternatives


def requirement_group_key(group: str) -> str:
    """Canonical, order-independent key for duplicate-recipe detection.

    `featurecounts` and `subread` collapse to one key; `picard|gatk` and
    `gatk|picard` collapse to the same key.
    """
    names = {
        _canonical_requirement_name(part)
        for part in group.split("|") if part.strip()
    }
    return "|".join(sorted(names))


def _name_patterns(names, not_followed_by: tuple[str, ...] = ()) -> list[str]:
    """Boundary-aware regex fragments for a set of accepted spellings."""
    return [
        pattern for pattern in
        (_tool_name_pattern(name, not_followed_by=not_followed_by)
         for name in names)
        if pattern
    ]


def _forbid_patterns(entry: str) -> list[str]:
    """Regex fragments for one `forbids` entry (method-guard semantics).

    Shared by the matcher and the contract validator so a forbid's effective
    scope cannot drift between them: the documented compound exceptions
    (e.g. `bwa-meth`) are applied in both places.
    """
    canonical = _canonical_requirement_name(entry.strip().lower())
    return _name_patterns(
        _equivalent_requirement_names(entry),
        not_followed_by=FORBID_COMPOUND_SUFFIXES.get(canonical, ()),
    )


def missing_required_tools(text: str, requires: list[str]) -> list[str]:
    """Return the `requires` entries not found in *text*.

    This is the single fidelity implementation used by the live harness
    and by `test_intents_contract.py` (which asserts every v2 requirement
    is named in its own intent text). Documented compound exclusions
    (``REQUIRE_COMPOUND_SUFFIXES``) apply per accepted spelling: requiring
    ``cellranger`` is not satisfied by the distinct Cell Ranger ARC
    product (``cellranger-arc`` / ``Cell Ranger ARC``), while requiring
    ``cellranger-arc`` still accepts it.
    """
    haystack = text.lower()
    missing = []
    for group in requires:
        patterns: list[str] = []
        for name in requirement_alternatives(group):
            patterns.extend(_name_patterns(
                [name],
                not_followed_by=REQUIRE_COMPOUND_SUFFIXES.get(
                    _canonical_requirement_name(name), ()
                ),
            ))
        if not any(re.search(pattern, haystack) for pattern in patterns):
            missing.append(group)
    return missing


def forbidden_methods_present(text: str, forbids: list[str]) -> list[str]:
    """Return the `forbids` entries named in *text* (the v2 method guard).

    A `forbids` entry names a tool/method that is known wrong for the assay
    (see the audit's single FLAWED finding, wgbs-bismark). Matching reuses
    the fidelity matcher: case and separators inside a name are flexible,
    separate alphanumeric tokens are never spliced, and the entry is
    expanded through the closed alias registry in both directions
    (``featurecounts`` also catches ``subread``; a forbidden alias catches
    its canonical spelling). That expansion is deliberately fail-closed:
    if the artifact names any documented spelling of a forbidden tool, the
    cell fails.

    Matching is textual presence over the whole artifact, also
    fail-closed: a comment or an ``echo`` that merely mentions the
    forbidden tool fails the cell. This is a narrow guard for specific
    audit-identified wrong methods, not a scientific judge, and it does
    not inspect invocations. Legitimate alternatives are left alone: a
    distinct token such as ``bwameth``/``bwameth.py`` never matches, and
    the documented compound exception ``bwa-meth``/``bwa meth`` is not
    read as the ``bwa`` aligner (see ``FORBID_COMPOUND_SUFFIXES``).
    """
    if not forbids:
        return []
    haystack = text.lower()
    found = []
    for entry in forbids:
        patterns = _forbid_patterns(entry)
        if any(re.search(pattern, haystack) for pattern in patterns):
            found.append(entry)
    return found


def method_steps_missing(text: str, steps: list[dict]) -> list[str]:
    """Return the ids of method steps whose `any_of` spellings are all absent.

    This is layer (d)'s text check (v3): one step passes when at least one
    of its `any_of` alternatives is named anywhere in the artifact. The
    per-spelling regex is built by the same `_name_patterns` helper the
    fidelity check uses, so boundary and separator semantics cannot drift
    between the two layers: `fastq-screen` matches `fastq_screen` and
    `FastQ Screen`, `bismark` matches `bismark_genome_preparation`, but
    `fast processing` does not satisfy `fastp` and `STARsolo` does not
    satisfy `star`.

    Matching is textual presence over the whole artifact, the same proxy
    the other layers use: a comment or an `echo` that names the step's
    keyword satisfies it. Layer (d) certifies that the named method steps
    appear, not that they are executed (or executed correctly), and not
    that the method is scientifically valid.
    """
    haystack = text.lower()
    missing = []
    for step in steps:
        patterns = _name_patterns(step.get("any_of", []))
        if not any(re.search(pattern, haystack) for pattern in patterns):
            missing.append(step["id"])
    return missing


def judge_workflow(text: str, spec: dict, gates: dict) -> dict:
    """Score one artifact under the cumulative judge layers.

    (a) ``gates_only_pass`` — every static gate passed.
    (b) ``gates_fidelity_pass`` — (a) AND every ``requires`` entry appears.
    (c) ``success`` for v1/v2 — (b) AND no ``forbids`` entry appears
        (method guard).
    (d) ``success`` for v3 — (c) AND every declared ``method_steps`` entry
        has one of its ``any_of`` spellings named (method contract).

    ``fidelity_pass``, ``method_guard_pass`` and ``method_steps_pass`` are
    also returned as the independent text verdicts the layers compose,
    plus the failure detail (``missing_required_tools`` /
    ``method_forbidden`` / ``method_steps_missing``). A spec without
    ``method_steps`` has ``method_steps_pass = True`` and an empty
    ``method_steps_missing``, so layer (d) equals layer (c) for v1/v2
    fixtures. This is the single judging implementation used by the live
    cell loop and by the provider-free negative-control tests, so the
    reported decomposition cannot drift from the campaign verdict.
    """
    gates_only_pass = bool(gates) and all(
        gate.get("pass", False) for gate in gates.values()
    )
    missing = missing_required_tools(text, spec.get("requires", []))
    forbidden = forbidden_methods_present(text, spec.get("forbids", []))
    steps_missing = method_steps_missing(text, spec.get("method_steps", []))
    fidelity_pass = not missing
    method_guard_pass = not forbidden
    method_steps_pass = not steps_missing
    return {
        "gates_only_pass": gates_only_pass,
        "fidelity_pass": fidelity_pass,
        "method_guard_pass": method_guard_pass,
        "gates_fidelity_pass": gates_only_pass and fidelity_pass,
        "success": (gates_only_pass and fidelity_pass and method_guard_pass
                    and method_steps_pass),
        "missing_required_tools": missing,
        "method_forbidden": forbidden,
        "method_steps_pass": method_steps_pass,
        "method_steps_missing": steps_missing,
    }


def judge_metadata(intents: list[dict],
                   method_steps_declared: bool | None = None) -> dict:
    """The judge's declared scope, recorded in the campaign results.json.

    `method_guard` lists every intent that declares a forbidden method, so a
    reader can tell which cells the guard applied to (all others are "no
    declaration" and have layer (c) equal to layer (b)).

    A fixture that declares any `method_steps` is judged as **judge v3**:
    the layer list gains (d) and the primary layer becomes
    `gates_fidelity_method_steps_method_guard`. `method_steps` maps each
    intent id to its declared step ids for the same scope-visibility
    reason. Fixtures without method steps keep the v2 metadata byte for
    byte (three layers, primary layer (c)).

    ``method_steps_declared`` lets the caller base the version on the full
    loaded fixture rather than a filtered campaign subset; when omitted the
    version is derived from ``intents``.
    """
    if method_steps_declared is None:
        method_steps_declared = any(row.get("method_steps") for row in intents)
    metadata = {
        "version": "v3" if method_steps_declared else "v2",
        "layers": (
            ["gates_only", "gates_fidelity", "gates_fidelity_method_guard",
             "gates_fidelity_method_steps_method_guard"]
            if method_steps_declared else
            ["gates_only", "gates_fidelity", "gates_fidelity_method_guard"]
        ),
        "primary_layer": (
            "gates_fidelity_method_steps_method_guard"
            if method_steps_declared else "gates_fidelity_method_guard"
        ),
        "method_guard": {
            row["id"]: row["forbids"]
            for row in intents if row.get("forbids")
        },
    }
    if method_steps_declared:
        metadata["method_steps"] = {
            row["id"]: [step["id"] for step in row["method_steps"]]
            for row in intents if row.get("method_steps")
        }
    return metadata


def _validate_method_steps(context: str, steps: object) -> None:
    """Validate an intent's optional v3 `method_steps` method contract.

    Shape only: each entry must carry a non-empty `id` (unique within the
    intent), a non-empty `description`, a non-empty `any_of` list of
    non-empty spelling patterns, and a non-empty `reason`. Layer (d)
    evaluates `any_of` with the fidelity matcher (boundary-aware,
    case/separator-flexible); an entry whose patterns are all absent fails
    the step.
    """
    if not isinstance(steps, list):
        raise ValueError(f"{context}: 'method_steps' must be a list")
    seen_ids: set[str] = set()
    for index, step in enumerate(steps):
        step_context = f"{context} method_steps[{index}]"
        if not isinstance(step, dict):
            raise ValueError(f"{step_context}: must be a JSON object")
        step_id = step.get("id")
        if not isinstance(step_id, str) or not step_id.strip():
            raise ValueError(f"{step_context}: missing or empty id")
        if step_id in seen_ids:
            raise ValueError(f"{step_context}: duplicate step id {step_id!r}")
        seen_ids.add(step_id)
        for key in ("description", "reason"):
            value = step.get(key)
            if not isinstance(value, str) or not value.strip():
                raise ValueError(f"{step_context}: missing or empty {key}")
        any_of = step.get("any_of")
        if not isinstance(any_of, list) or not any_of:
            raise ValueError(f"{step_context}: 'any_of' must be a non-empty list")
        for pattern in any_of:
            if not isinstance(pattern, str) or not pattern.strip():
                raise ValueError(
                    f"{step_context}: invalid any_of entry {pattern!r}"
                )


def validate_intents_payload(payload: object,
                             forbid_duplicate_recipes: bool = False) -> list[dict]:
    """Validate the shape of an intent-set fixture; raise ValueError.

    Enforced invariants: a JSON object with a non-empty `intents` array;
    every row carries non-empty id/tier/domain/intent; tiers are known;
    ids are unique; `requires` is a list of non-empty `|` groups; the
    optional `forbids` guard is a list of non-empty spellings; the
    optional v3 `method_steps` method contract is a list of entries with
    a non-empty, intent-unique `id`, a non-empty `description`, a
    non-empty `any_of` list of non-empty strings, and a non-empty
    `reason`; `vague` is a bool; vague intents carry an empty `requires`,
    `forbids`, and `method_steps` list; and specified intents carry at
    least one requirement.
    With ``forbid_duplicate_recipes`` (v2 and later), no two specified
    intents may share the same normalized tool recipe — the `chipseq-broad`
    duplicate finding. The historical v1 fixture deliberately keeps its
    duplicate and is loaded without that check.
    Fixtures without `method_steps` (v1/v2) stay valid and are judged
    exactly as before.
    Semantic checks (canonical spellings, requires/text alignment) are
    version-specific and live in `validate_requires_alignment`.
    """
    if not isinstance(payload, dict):
        raise ValueError("intent set must be a JSON object")
    rows = payload.get("intents")
    if not isinstance(rows, list) or not rows:
        raise ValueError("intent set must carry a non-empty 'intents' array")

    seen_ids: set[str] = set()
    seen_recipes: dict[tuple[str, ...], str] = {}
    for index, row in enumerate(rows):
        context = f"intents[{index}]"
        if not isinstance(row, dict):
            raise ValueError(f"{context}: must be a JSON object")
        intent_id = row.get("id")
        if not isinstance(intent_id, str) or not intent_id.strip():
            raise ValueError(f"{context}: missing or empty id")
        context = f"intent {intent_id!r}"
        for key in ("tier", "domain", "intent"):
            value = row.get(key)
            if not isinstance(value, str) or not value.strip():
                raise ValueError(f"{context}: missing or empty {key}")
        if row["tier"] not in TIERS:
            raise ValueError(f"{context}: tier {row['tier']!r} not one of {TIERS}")
        if intent_id in seen_ids:
            raise ValueError(f"{context}: duplicate id")
        seen_ids.add(intent_id)

        requires = row.get("requires")
        if not isinstance(requires, list):
            raise ValueError(f"{context}: 'requires' must be a list")
        for group in requires:
            if not isinstance(group, str) or not any(
                part.strip() for part in group.split("|")
            ):
                raise ValueError(f"{context}: invalid requires entry {group!r}")

        # Optional narrow wrong-method guard (v2). Shape only here; the
        # semantic checks (canonical names, no require/forbid overlap) live
        # in `validate_forbidden_methods`.
        forbids = row.get("forbids", [])
        if not isinstance(forbids, list):
            raise ValueError(f"{context}: 'forbids' must be a list")
        for entry in forbids:
            if not isinstance(entry, str) or not entry.strip():
                raise ValueError(f"{context}: invalid forbids entry {entry!r}")

        # Optional v3 method contract (shape only; layer (d) evaluates the
        # `any_of` patterns with the shared fidelity matcher). Absent on
        # v1/v2 fixtures, which therefore judge exactly as before.
        if "method_steps" in row:
            _validate_method_steps(context, row["method_steps"])

        vague = row.get("vague", False)
        if not isinstance(vague, bool):
            raise ValueError(f"{context}: 'vague' must be a boolean")
        if vague:
            if requires:
                raise ValueError(
                    f"{context}: vague intents must carry an empty requires list"
                )
            if forbids:
                raise ValueError(
                    f"{context}: vague intents must carry an empty forbids list"
                )
            # The v3 design contract: a vague cell has no assay to judge, so
            # a non-empty method-step list is a fixture error (an empty list
            # is accepted). `_validate_method_steps` already checked shape.
            if row.get("method_steps"):
                raise ValueError(
                    f"{context}: vague intents must carry an empty "
                    "method_steps list"
                )
            continue
        if not requires:
            raise ValueError(
                f"{context}: specified intents must name at least one required tool"
            )
        if forbid_duplicate_recipes:
            recipe = tuple(sorted(requirement_group_key(group) for group in requires))
            if recipe in seen_recipes:
                raise ValueError(
                    f"{context}: duplicate tool recipe {list(recipe)} "
                    f"(also used by {seen_recipes[recipe]!r})"
                )
            seen_recipes[recipe] = intent_id
    return rows


def validate_requires_alignment(rows: list[dict]) -> list[str]:
    """Check every requirement is named in its intent text and canonical.

    Returns a list of human-readable errors (empty = clean). This is
    v2-specific: it enforces that `requires` cannot drift into package
    names the prompt never mentions (the GATE-UNFAIR finding) and that a
    row cannot be shifted onto another intent's tool list.
    """
    errors: list[str] = []
    for row in rows:
        if row.get("vague"):
            continue
        for group in row["requires"]:
            for alternative in group.split("|"):
                name = alternative.strip().lower()
                if name not in CANONICAL_REQUIRED_TOOLS:
                    errors.append(
                        f"{row['id']}: requires entry {alternative!r} is not a "
                        "canonical v2 tool name"
                    )
        missing = missing_required_tools(row["intent"], row["requires"])
        for group in missing:
            errors.append(
                f"{row['id']}: requires {group!r} is not named in the intent text"
            )
    return errors


def validate_forbidden_methods(rows: list[dict]) -> list[str]:
    """Check the optional per-intent `forbids` method guard (v2-specific).

    The guard is deliberately narrow: an entry must be a canonical v2 tool
    name (so the fixture cannot smuggle in an undeclared spelling), a vague
    intent may not carry one (there is no assay to judge), and no entry may
    also be required (a contract that both requires and forbids the same
    tool is contradictory and would fail every correct artifact).

    The require/forbid overlap is evaluated with the guard's own boundary
    matcher, not a spelling-set intersection: forbidding `bwa` conflicts
    with requiring `bwa-mem2` because the guard matches `bwa-mem2` as the
    `bwa` aligner, even though the two spellings are not aliases. The
    documented compound exceptions apply here too (`bwa` does not conflict
    with `bwa-meth`).

    Returns a list of human-readable errors (empty = clean).
    """
    errors: list[str] = []
    for row in rows:
        forbids = row.get("forbids", [])
        if row.get("vague"):
            if forbids:
                errors.append(f"{row['id']}: vague intents must not carry forbids")
            continue
        required = sorted({
            spelling
            for group in row.get("requires", [])
            for spelling in requirement_alternatives(group)
        })
        for entry in forbids:
            name = entry.strip().lower()
            if name not in CANONICAL_REQUIRED_TOOLS:
                errors.append(
                    f"{row['id']}: forbids entry {entry!r} is not a "
                    "canonical v2 tool name"
                )
            patterns = _forbid_patterns(entry)
            conflicts = [
                spelling for spelling in required
                if any(re.search(pattern, spelling) for pattern in patterns)
            ]
            if conflicts:
                errors.append(
                    f"{row['id']}: forbids entry {entry!r} is also required "
                    f"(matching spellings {conflicts})"
                )
    return errors


def load_intents(path: Path, forbid_duplicate_recipes: bool = False) -> dict:
    """Load and shape-validate an intent-set fixture."""
    payload = json.loads(path.read_text())
    validate_intents_payload(
        payload, forbid_duplicate_recipes=forbid_duplicate_recipes
    )
    return payload


def anthropic_chat(creds: dict, model: str, system: str, user: str,
                   max_tokens: int, timeout: float,
                   temperature: float | None = 0.0) -> tuple[str | None, dict, str | None]:
    """One Anthropic-messages call. Returns (text, usage, error).

    temperature defaults to 0 so unconstrained-arm draws are as deterministic as
    the provider allows; the Anthropic Messages API has no seed field, so
    providers behind an Anthropic-compatible endpoint may still vary (#948
    P3-12 — only the *judging* is deterministic, never the sampling).
    """
    base = creds["api_url"].rstrip("/")
    body: dict = {
        "model": model,
        "max_tokens": max_tokens,
        "system": system,
        "messages": [{"role": "user", "content": user}],
    }
    if temperature is not None:
        body["temperature"] = temperature
    payload = json.dumps(body).encode()
    req = urllib.request.Request(
        f"{base}/v1/messages", data=payload, method="POST",
        headers={
            "content-type": "application/json",
            "anthropic-version": "2023-06-01",
            "x-api-key": creds["api_key"],
            "authorization": f"Bearer {creds['api_key']}",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            data = json.load(resp)
    except Exception as e:  # noqa: BLE001 — report any transport/API error verbatim
        return None, {}, str(e)[:500]
    if not isinstance(data, dict):
        return None, {}, "unexpected response shape (not a JSON object)"
    if data.get("type") == "error":
        return None, {}, data.get("error", {}).get("message", "unknown API error")[:500]
    text = "".join(b.get("text", "") for b in data.get("content", [])
                   if b.get("type") == "text")
    usage_in = data.get("usage", {}).get("input_tokens", 0)
    usage_out = data.get("usage", {}).get("output_tokens", 0)
    return text or None, {
        "input": usage_in,
        "output": usage_out,
        # The endpoint may route an alias to a different backend model; the
        # reported identity is evidence, never a substitution.
        "reported_model": data.get("model"),
    }, None


def openai_chat_url(api_url: str) -> str:
    """Resolve an OpenAI-compatible chat-completions URL.

    Mirrors ``OpenAiBackend::new_labeled`` (crates/oxo-flow-ai/src/provider.rs):
    a full ``/chat/completions`` URL passes through, a base containing
    ``/v1`` appends the suffix, any other versioned base (GLM's ``/v4``)
    appends the suffix as-is, and an unversioned base gains ``/v1`` first.
    """
    url = api_url.strip().rstrip("/")
    if "/chat/completions" in url:
        return url
    if "/v1" in url or re.search(r"/v\d", url):
        return f"{url}/chat/completions"
    return f"{url}/v1/chat/completions"


def openai_chat(creds: dict, model: str, system: str, user: str,
                max_tokens: int, timeout: float,
                temperature: float | None = 0.0) -> tuple[str | None, dict, str | None]:
    """One OpenAI-compatible chat-completions call. Returns (text, usage, error).

    This is the same wire protocol the CLI's OpenAI backend uses, so Arm A's
    bare prompt runs against the same model identity as Arms B/C when the
    operator's provider is OpenAI-compatible. The prompt is unchanged.
    """
    body = {
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "max_tokens": max_tokens,
    }
    if temperature is not None:
        body["temperature"] = temperature
    req = urllib.request.Request(
        openai_chat_url(creds["api_url"]),
        data=json.dumps(body).encode(),
        method="POST",
        headers={
            "content-type": "application/json",
            "authorization": f"Bearer {creds['api_key']}",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            data = json.load(resp)
    except Exception as e:  # noqa: BLE001 — report any transport/API error verbatim
        return None, {}, str(e)[:500]
    if not isinstance(data, dict):
        return None, {}, "unexpected response shape (not a JSON object)"
    if data.get("error"):
        error = data["error"]
        message = error.get("message") if isinstance(error, dict) else error
        return None, {}, str(message or "unknown API error")[:500]
    choices = data.get("choices") or []
    message = choices[0].get("message", {}) if choices else {}
    text = message.get("content")
    usage = data.get("usage") or {}
    return text if isinstance(text, str) and text else None, {
        "input": usage.get("prompt_tokens", 0),
        "output": usage.get("completion_tokens", 0),
        "reported_model": data.get("model"),
    }, None


def resolve_arm_a_protocol(requested: str, provider: str) -> str:
    """Pick Arm A's wire protocol; ``auto`` follows the resolved provider."""
    if requested != "auto":
        return requested
    return "anthropic" if provider == "claude" else "openai"


def build_child_env(creds: dict) -> dict[str, str]:
    """Environment for ``template --ai``: resolved provider + requested alias.

    Every ambient provider credential is scrubbed first: the host may export
    an unrelated coding agent's token, and a campaign must spend only the
    resolved oxo-flow provider (issue #1395). The generic OXO_FLOW_AI_* trio
    is honored by every provider kind, so one mapping covers claude, openai,
    deepseek, and ollama.

    ``creds["model"]`` is the model the child is pinned to. The engine arms
    pass a copy of the resolved credentials whose ``model`` is the PER-CELL
    requested alias, so a multi-model campaign really switches the engine's
    model (the config-file default otherwise wins). The engine resolves
    ``[global, env, project, workflow, rule, cli_overrides]`` in that order
    (crates/oxo-flow-ai/src/config.rs), so the env tier ``OXO_FLOW_AI_MODEL``
    overrides the global config file; a campaign run directory carries no
    project/workflow AI config.
    """
    env = {key: value for key, value in os.environ.items()
           if key not in AMBIENT_CREDENTIAL_VARS}
    env["OXO_FLOW_AI_PROVIDER"] = creds["provider"]
    env["OXO_FLOW_AI_API_KEY"] = creds["api_key"]
    env["OXO_FLOW_AI_API_URL"] = creds["api_url"]
    env["OXO_FLOW_AI_MODEL"] = creds["model"]
    return env


ARMS = ("unconstrained", "syntax-only", "full-contract")


# OPT-12 (#1520): per-arm sampling parameters, DECLARED per arm instead of
# inherited by accident.
#
# Output budget — ONE pre-registered value for every arm. The engine arms
# (B/C) inherit ``OXO_FLOW_AI_MAX_TOKENS`` from the operator environment
# (frozen at 16384 by the campaign pre-registration and verified against
# ``statistical_report.FROZEN_BUDGET_ENV`` at analysis time); Arm A's direct
# API call historically hardcoded 8192, an output-budget asymmetry the v3
# report did not disclose. ``frozen_output_budget()`` derives Arm A's budget
# from that same frozen constant, so the two arms cannot drift apart without
# the analysis gate failing too.
#
# Temperature — Arm A pins 0.0 (a deliberate determinism choice, kept);
# Arms B/C run the engine CLI, which sends no temperature field, so they
# inherit the provider's server-side default. That asymmetry is disclosed in
# the v3 report's post-hoc addendum and stays an explicit, per-arm constant.
ENGINE_ARM_SAMPLING = {
    "max_tokens_env": "OXO_FLOW_AI_MAX_TOKENS",
    "temperature": None,  # engine CLI sends no temperature → provider default
}
ARM_A_TEMPERATURE = 0.0
ARM_B_C_TEMPERATURE = ENGINE_ARM_SAMPLING["temperature"]


def frozen_output_budget() -> int:
    """The ONE pre-registered output-token budget shared by every arm.

    Single source: the frozen engine budget
    (``statistical_report.FROZEN_BUDGET_ENV["OXO_FLOW_AI_MAX_TOKENS"]``),
    imported lazily to mirror this module's cycle-avoidance convention
    (statistical_report imports run_eval inside its functions too). Never
    retype the number at a call site; a budget change is a pre-registration
    change to FROZEN_BUDGET_ENV and moves both arms together.
    """
    import statistical_report
    return int(statistical_report.FROZEN_BUDGET_ENV["OXO_FLOW_AI_MAX_TOKENS"])


def template_command(variant: str, intent: str, run_dir: Path, binary: str,
                     args) -> list[str]:
    """Engine argv for Arms B/C. Arm C adds the contract-feedback toggle.

    Kept as one helper so the Arm B / Arm C distinction is testable and
    cannot silently drift: the ONLY difference is the
    ``--ai-contract-feedback`` flag.
    """
    cmd = [binary, "template", "--ai", intent, "-o", f"{run_dir}/",
           "--no-color"]
    if args.max_retries is not None:
        cmd += ["--ai-max-retries", str(args.max_retries)]
    if args.profile != "compact":
        cmd += ["--ai-team-profile", args.profile]
    if args.attempts != 1:
        cmd += ["--ai-attempts", str(args.attempts)]
    # The ONLY difference between Arm B and Arm C: whether the engine's
    # generation validator runs the BioTypes / scientific-preflight /
    # deep-check contract feedback loop (--ai-contract-feedback). Arm B
    # omits it (syntax + structural feedback only); Arm C enables it.
    if variant == "full-contract":
        cmd += ["--ai-contract-feedback"]
    return cmd


# ── Capture-time failure classification (OPT-11, systematic plan §4.1) ──────
#
# The v3 campaign recorded only the opaque ``template exited 1`` for 204 of
# its 219 failed engine-arm cells; the real terminal cause lived in the
# gitignored ``cli.log`` and had to be reconstructed post hoc. From this
# instrument version on, every failed generation records a structured
# ``failure`` object (``{class, detail}``) IN ADDITION to the legacy
# ``error`` message, so a committed results.json is self-describing without
# artifact reconstruction.
#
# Classes (superset of the plan §4.1 taxonomy):
#
#   http_{status}        the provider returned an HTTP error status (504,
#                        429, …), parsed from the terminal error text
#   rate_limited         the CLI's own rate-limit phrasing
#                        ("Rate limited by openai.")
#   send_error           the request never completed: connection-level,
#                        DNS, or TLS failure ("error sending request", …)
#   timeout              the harness cell timeout
#                        (subprocess.TimeoutExpired) or a transport
#                        timeout phrase
#   max_rounds_exhausted the engine agent loop used up its correction
#                        rounds — a product failure, never infrastructure
#   extraction_failed    a completed response yielded no workflow (no TOML
#                        fence / no .oxoflow file)
#   cli_nonzero          the CLI exited nonzero with no recognized provider
#                        error — a genuine CLI failure
#   unknown              no evidence matched anything above
#
# ``detail`` is the sanitized terminal evidence (provider endpoints
# stripped, length-bounded) via ``statistical_report.sanitize_error`` — the
# same redaction the frozen analysis applies — so a committed cell never
# carries an endpoint URL. Frozen v2/v3 evidence is never re-scored: the
# post-hoc ``v3_mechanism_analysis`` classifier stays untouched (its
# taxonomy, e.g. ``transport_504``, documents THAT frozen instrument; this
# is the new capture-time one).

# The single separator run_generation writes between the captured stdout
# and stderr halves of cli.log — named once so the writer and the
# terminal-line selector cannot drift apart.
_CLI_LOG_STDERR_MARK = "--- stderr ---"

# Provider HTTP error statuses only: 4xx/5xx. A 2xx/3xx mention in an
# error line is not a failure and must never classify as one.
_HTTP_STATUS_RE = re.compile(
    r"\bhttp(?:\s*(?:status|error|code))?\s*([45]\d{2})\b", re.IGNORECASE)

# Phrases that denote an HTTP status without carrying the number. Checked
# in this order so the most specific wins.
_STATUS_PHRASES = (
    ("gateway timeout", 504),
    ("bad gateway", 502),
    ("service unavailable", 503),
    ("internal server error", 500),
)

_SEND_ERROR_RE = re.compile(
    r"error sending request"
    r"|connection (?:reset|refused|aborted|closed)"
    r"|remote end closed"
    r"|broken pipe"
    r"|nodename nor servname"
    r"|name or service not known"
    r"|getaddrinfo"
    r"|unreachable"
    r"|tls handshake",
    re.IGNORECASE)

_TIMEOUT_RE = re.compile(r"\btimed?\s*out\b|\btimeout\b|\btime\s*out\b",
                         re.IGNORECASE)

_EXTRACTION_RE = re.compile(
    r"no toml found in response|no \.oxoflow file produced", re.IGNORECASE)


def _terminal_error_text(error: object, cli_output: object) -> str:
    """The single terminal evidence line for a failed generation.

    Engine CLI logs carry one terminal ``Error:`` line after the engine's
    own retries (the same line the frozen post-hoc analysis greps); the
    LAST one is the real cause. Without one, the last non-empty captured
    line is the best available evidence — the cli.log section separators
    are dropped from the candidates so an empty stderr cannot mask the
    real stdout evidence behind the literal ``--- stderr ---`` line. A
    direct Arm A error passes through unchanged.
    """
    if cli_output:
        lines = [ln.strip() for ln in str(cli_output).splitlines()
                 if ln.strip() and ln.strip() != _CLI_LOG_STDERR_MARK]
        error_lines = [ln for ln in lines if ln.startswith("Error:")]
        if error_lines:
            return error_lines[-1]
        return lines[-1] if lines else ""
    return str(error or "").strip()


def _classify_text(text: str) -> str | None:
    """Map one terminal error line to its failure class (None = no match)."""
    low = text.lower()
    if "max rounds" in low:
        return "max_rounds_exhausted"
    if "rate limited" in low:
        return "rate_limited"
    status = _HTTP_STATUS_RE.search(text)
    if status:
        return f"http_{status.group(1)}"
    for phrase, code in _STATUS_PHRASES:
        if phrase in low:
            return f"http_{code}"
    if _SEND_ERROR_RE.search(text):
        return "send_error"
    if _TIMEOUT_RE.search(low):
        return "timeout"
    if _EXTRACTION_RE.search(low):
        return "extraction_failed"
    return None


def classify_failure(*, error=None, cli_output=None, exit_code=None,
                     timed_out=False) -> dict:
    """Classify one failed generation from the evidence already in hand.

    Detection order is most-specific-first: the harness's own timeout flag
    (the exception type — the strongest evidence), then the product-failure
    max-rounds signal, then provider transport evidence (rate limit, HTTP
    status, send/timeout phrases), extraction, a genuine nonzero CLI exit,
    and finally ``unknown``. Returns ``{"class": ..., "detail": ...}``
    where ``detail`` is sanitized (provider endpoints stripped, 240-char
    bound) — the dict is never ``None``, so a committed cell always answers
    "why" without artifact reconstruction.
    """
    text = _terminal_error_text(error, cli_output)
    failure_class = (
        "timeout" if timed_out
        else (_classify_text(text)
              or ("cli_nonzero" if exit_code not in (None, 0) else None)
              or "unknown"))
    import statistical_report  # lazy, mirrors this module's convention
    detail = statistical_report.sanitize_error(text) or ""
    if timed_out and not detail:
        detail = "harness generation timeout"
    return {"class": failure_class, "detail": detail}


def run_generation(variant: str, intent: str, model: str, run_dir: Path,
                   creds: dict, binary: str, args) -> dict:
    """Generate a workflow. Returns usage/meta dict; writes workflow.oxoflow."""
    meta: dict = {
        "generated": False, "input_tokens": 0, "output_tokens": 0,
        "tool_calls": None, "rounds": None, "error": None,
        "failure": None,
        "provider": creds["provider"], "protocol": None,
        "requested_model": model, "reported_model": None,
        "generation_path": None, "generation_command": None,
        "contract_feedback": None,
    }
    started = time.time()
    meta["wall_s"] = None

    if variant == "unconstrained":
        protocol = resolve_arm_a_protocol(args.arm_a_protocol, creds["provider"])
        chat = anthropic_chat if protocol == "anthropic" else openai_chat
        text, usage, err = chat(
            creds, model, NAIVE_SYSTEM.format(intent=intent),
            f"## User Request\nGenerate a .oxoflow pipeline for: {intent}\n\n"
            "## Task\nGenerate the optimized .oxoflow TOML configuration now. "
            "Output inside ```toml fences.",
            # OPT-12 (#1520): the same frozen budget the engine arms run
            # under, and an explicitly declared per-arm temperature.
            max_tokens=frozen_output_budget(), timeout=args.timeout,
            temperature=ARM_A_TEMPERATURE,
        )
        meta["protocol"] = protocol
        meta["generation_path"] = "direct"
        meta["reported_model"] = usage.get("reported_model")
        meta["input_tokens"] = usage.get("input", 0)
        meta["output_tokens"] = usage.get("output", 0)
        if err:
            meta["error"] = err
            meta["failure"] = classify_failure(error=err)
            meta["wall_s"] = round(time.time() - started, 1)
            return meta
        toml = extract_toml(text or "")
        if not toml:
            meta["error"] = "no TOML found in response"
            meta["failure"] = classify_failure(error=meta["error"])
            meta["wall_s"] = round(time.time() - started, 1)
            return meta
        (run_dir / "workflow.oxoflow").write_text(toml)
        meta["generated"] = True

    elif variant in ("syntax-only", "full-contract"):
        # Route the PER-CELL requested alias into the engine child. The
        # resolved config model is the campaign default; passing it unchanged
        # would silently run every engine arm on one model while the rows are
        # labeled with the requested alias (L4 pre-data routing amendment).
        env = build_child_env({**creds, "model": model})
        sessions = Path.home() / ".oxo-flow/ai_sessions"
        before = {p.name: p.stat().st_mtime for p in sessions.glob("*-template-*.json")} \
            if sessions.exists() else {}
        cmd = template_command(variant, intent, run_dir, binary, args)
        meta["protocol"] = "engine"
        meta["generation_path"] = "engine"
        meta["generation_command"] = cmd
        meta["contract_feedback"] = variant == "full-contract"
        # The argv is direct evidence that Arm C ran the contract-feedback
        # path and Arm B did not; `env_model` is direct evidence that the
        # child was pinned to the per-cell requested alias. Neither carries
        # credentials.
        (run_dir / "argv.json").write_text(json.dumps({
            "argv": cmd,
            "provider": creds["provider"],
            "requested_model": model,
            "env_model": env["OXO_FLOW_AI_MODEL"],
            "contract_feedback": meta["contract_feedback"],
        }, indent=2))
        try:
            proc = subprocess.run(cmd, cwd=run_dir, env=env, timeout=args.timeout,
                                  capture_output=True, text=True)
            cli_log = (proc.stdout + "\n" + _CLI_LOG_STDERR_MARK + "\n"
                       + proc.stderr)
            (run_dir / "cli.log").write_text(cli_log)
            if proc.returncode != 0:
                meta["error"] = f"template exited {proc.returncode}"
                # The terminal cause is classified from the SAME captured
                # log the cli.log artifact holds — the last ``Error:`` line
                # the engine wrote after its own retries.
                meta["failure"] = classify_failure(cli_output=cli_log,
                                                   exit_code=proc.returncode)
        except subprocess.TimeoutExpired:
            meta["error"] = "generation timed out"
            meta["failure"] = classify_failure(error=meta["error"],
                                               timed_out=True)
            meta["wall_s"] = round(time.time() - started, 1)
            return meta
        # Token accounting: ALL template sessions created by this run
        # (multi-attempt runs archive one session per attempt — the spend
        # is the sum, and quoting only the newest would undercount).
        if sessions.exists():
            new = [p for p in sessions.glob("*-template-*.json")
                   if p.stat().st_mtime > started
                   and p.name not in before]
            if new:
                snap = max(new, key=lambda p: p.stat().st_mtime)
                (run_dir / "session.json").write_text(snap.read_text())
                tin = tout = 0
                tools = 0
                for p in new:
                    try:
                        s = json.loads(p.read_text())
                        u = s.get("total_usage", {})
                        tin += u.get("prompt_tokens", 0)
                        tout += u.get("completion_tokens", 0)
                        tools += len(s.get("tool_calls", []))
                    except json.JSONDecodeError:
                        pass
                meta["input_tokens"] = tin
                meta["output_tokens"] = tout
                meta["tool_calls"] = tools
                meta["sessions"] = len(new)
                try:
                    snap_json = json.loads(snap.read_text())
                    meta["reported_model"] = snap_json.get("model") or None
                    meta["session_provider"] = snap_json.get("provider") or None
                except json.JSONDecodeError:
                    pass
        # rglob: a relative -o target resolved inside a relative run_dir can
        # nest the artifact one level deeper — find it wherever it landed.
        wf = sorted(run_dir.rglob("*.oxoflow"))
        if wf:
            meta["generated"] = True
        elif not meta["error"]:
            meta["error"] = "no .oxoflow file produced"
            meta["failure"] = classify_failure(error=meta["error"])
    else:
        sys.exit(f"unknown variant: {variant} (expected one of {', '.join(ARMS)})")

    meta["wall_s"] = round(time.time() - started, 1)
    return meta


def run_gates(binary: str, wf: Path, run_dir: Path) -> dict:
    """The three static gates. Exit 0 = pass. JSON captured separately."""
    gates = {}
    for gate in ("validate", "dry-run", "lint"):
        out = run_dir / f"{gate}.json"
        err = run_dir / f"{gate}.err"
        try:
            # Same convention as eval/scripts/runner.py: cwd = run dir, file
            # addressed by basename — safe even when `wf` is a relative path.
            proc = subprocess.run([binary, gate, "--json", wf.name],
                                  cwd=run_dir, timeout=120,
                                  capture_output=True, text=True)
        except subprocess.TimeoutExpired:
            gates[gate] = {"exit": 124, "pass": False}
            continue
        out.write_text(proc.stdout)
        err.write_text(proc.stderr)
        entry: dict = {"exit": proc.returncode, "pass": proc.returncode == 0}
        try:
            j = json.loads(proc.stdout)
            if gate == "validate":
                entry["valid"] = j.get("valid")
                entry["n_errors"] = len(j.get("errors", []))
                entry["n_missing_inputs"] = len(j.get("missing_inputs", []))
            elif gate == "lint":
                entry["n_warnings"] = len(j.get("warnings", [])) or None
        except json.JSONDecodeError:
            pass
        gates[gate] = entry
    return gates


def cost_usd(model: str, tin: int, tout: int) -> float:
    pin, pout = PRICE_PER_MTOK.get(model, PRICE_PER_MTOK["*"])
    return tin * pin / 1e6 + tout * pout / 1e6


# ── Automatic integrity summary (OPT-11, systematic plan §4.6) ──────────────
#
# The plan requires every campaign report to carry an integrity summary:
# failure-class counts, the infrastructure failure rate per arm/provider,
# arm imbalance, and warnings against the §5 acceptance thresholds
# (infrastructure rate ≤ 2%, arm imbalance ≤ 2 cells per provider — above
# them the run is an operational failure and is restarted fresh, both
# attempts recorded). It also QUOTES the recorded ``arm_sampling`` budget
# block (#1537) and ``budget_env`` instead of re-deriving budgets from
# harness source, per the v3 report's OPT-11 carry note.
#
# Legacy rows (frozen v1/v2/v3 results.json) carry no per-cell ``failure``
# field; a failed legacy row counts as ``unclassified``, never guessed.
# Rendering is byte-stable for that legacy shape: the report section is
# emitted only when the campaign carries integrity inputs (a recorded
# ``arm_sampling``/``budget_env`` or any per-cell ``failure``), so
# re-aggregating a frozen v1/v2/v3 dataset reproduces its report exactly.

INFRASTRUCTURE_FAILURE_CLASSES = frozenset({
    "rate_limited", "send_error", "timeout",
})
UNCLASSIFIED_FAILURE_CLASS = "unclassified"
INTEGRITY_THRESHOLDS = {
    "infrastructure_rate": 0.02,  # plan §5: per arm/provider
    "arm_imbalance_cells": 2,     # plan §5: per provider
}


def is_infrastructure_failure_class(failure_class: str | None) -> bool:
    """True for classes the provider/proxy caused (never the product).

    ``http_`` classes count only when they name a 4xx/5xx status — a
    2xx/3xx mention is not infrastructure. (This taxonomy is pinned per
    campaign; any rename must be frozen in the NEXT pre-registration
    before data collection, never applied to recorded data.)
    """
    return (failure_class in INFRASTRUCTURE_FAILURE_CLASSES
            or bool(failure_class)
            and (failure_class.startswith("http_4")
                 or failure_class.startswith("http_5")))


def integrity_summary(runs: list[dict], *, arm_sampling=None,
                      budget_env=None) -> dict:
    """Summarize a results.json ``runs`` list by failure class (pure).

    Cells recorded by the OPT-11 instrument carry ``failure =
    {class, detail}``; a legacy row whose generation failed without the
    field counts as ``unclassified``. The infrastructure rate denominator
    is ALL cells of the arm/provider (the ITT denominator), matching the
    plan §5 acceptance wording. Unknown is never zero: an arm whose
    failures are ALL legacy unclassified has rate ``None`` (rendered
    "unknown") — those failures may hide infrastructure, and a 0 must
    never be fabricated. Every dynamic collection is iterated sorted, so
    the summary is deterministic for a given dataset.
    """
    failure_classes: dict[str, dict[str, int]] = {}
    cells_by_model_arm: dict[tuple[str, str], int] = {}
    infra_by_model_arm: dict[tuple[str, str], int] = {}
    classified_by_model_arm: dict[tuple[str, str], int] = {}
    unclassified_by_model_arm: dict[tuple[str, str], int] = {}
    unclassified = 0
    for row in runs:
        arm = str(row.get("variant") or "unknown")
        model = str(row.get("model") or "unknown")
        cells_by_model_arm[(model, arm)] = \
            cells_by_model_arm.get((model, arm), 0) + 1
        failure = row.get("failure")
        if failure is None:
            # Legacy row: count it only when its generation demonstrably
            # failed; a successful legacy row has nothing to classify.
            if row.get("generated") is False and row.get("error"):
                failure_class = UNCLASSIFIED_FAILURE_CLASS
                unclassified += 1
                key = (model, arm)
                unclassified_by_model_arm[key] = \
                    unclassified_by_model_arm.get(key, 0) + 1
            else:
                continue
        else:
            failure_class = str(failure.get("class")
                                or UNCLASSIFIED_FAILURE_CLASS)
            key = (model, arm)
            classified_by_model_arm[key] = \
                classified_by_model_arm.get(key, 0) + 1
        arm_classes = failure_classes.setdefault(arm, {})
        arm_classes[failure_class] = arm_classes.get(failure_class, 0) + 1
        if is_infrastructure_failure_class(failure_class):
            infra_by_model_arm[(model, arm)] = \
                infra_by_model_arm.get((model, arm), 0) + 1

    models = sorted({m for m, _ in cells_by_model_arm})
    infra_rate: dict[str, dict] = {}
    imbalance: dict[str, dict] = {}
    for model in models:
        arms = sorted({a for m, a in cells_by_model_arm if m == model})
        infra_rate[model] = {}
        counts = {}
        for arm in arms:
            key = (model, arm)
            cells = cells_by_model_arm[key]
            infra = infra_by_model_arm.get(key, 0)
            counts[arm] = cells
            # Unknown is never zero: an arm whose failures are ALL legacy
            # (unclassified) may be hiding infrastructure failures — its
            # rate is unknown, not 0. A single classified failure makes
            # the recorded rate computable.
            classified = classified_by_model_arm.get(key, 0)
            legacy_only = (classified == 0
                           and unclassified_by_model_arm.get(key, 0) > 0)
            infra_rate[model][arm] = {
                "cells": cells,
                "infrastructure_failures": infra,
                "rate": None if (legacy_only or not cells)
                else round(infra / cells, 4),
            }
        imbalance[model] = {
            "cells_by_arm": counts,
            "imbalance": max(counts.values()) - min(counts.values()),
        }

    warnings = []
    for model in models:
        for arm, stats in infra_rate[model].items():
            rate = stats["rate"]
            if rate is not None and rate > INTEGRITY_THRESHOLDS["infrastructure_rate"]:
                warnings.append(
                    f"infrastructure failure rate {rate:.1%} for "
                    f"{model}/{arm} exceeds the "
                    f"{INTEGRITY_THRESHOLDS['infrastructure_rate']:.0%} plan "
                    "threshold (plan §5: operational failure, restart fresh)")
    for model in models:
        entry = imbalance[model]
        if entry["imbalance"] > INTEGRITY_THRESHOLDS["arm_imbalance_cells"]:
            warnings.append(
                f"arm imbalance {entry['imbalance']} cells for {model} exceeds "
                f"the {INTEGRITY_THRESHOLDS['arm_imbalance_cells']}-cell plan "
                "threshold (plan §5: operational failure, restart fresh)")

    return {
        "cells": len(runs),
        "failure_classes": {arm: dict(sorted(counts.items()))
                            for arm, counts in sorted(failure_classes.items())},
        "unclassified_failures": unclassified,
        "infrastructure_rate_by_model_arm": infra_rate,
        "arm_imbalance_by_model": imbalance,
        "thresholds": dict(INTEGRITY_THRESHOLDS),
        "warnings": warnings,
        # Quoted from the recorded evidence, never re-derived (the v3
        # report's OPT-11 carry note).
        "budget": {"arm_sampling": arm_sampling, "budget_env": budget_env},
    }


def render_integrity_summary(summary: dict) -> list[str]:
    """Markdown lines for the campaign report's integrity section."""
    lines = [
        "## Integrity summary", "",
        "Capture-time failure classification (OPT-11, systematic plan "
        "§4.1/§4.6). Legacy rows without the per-cell ``failure`` field "
        "count as ``unclassified``, never guessed.", "",
    ]
    classes = summary["failure_classes"]
    unclassified = summary["unclassified_failures"]
    if not classes and not unclassified:
        lines += ["No generation failures recorded.", ""]
    else:
        lines += ["| arm | failure class | cells |", "|---|---|---|"]
        for arm, class_counts in classes.items():
            for failure_class, count in class_counts.items():
                lines.append(f"| {arm} | {failure_class} | {count} |")
        if unclassified:
            lines.append(f"| * | {UNCLASSIFIED_FAILURE_CLASS} "
                         f"(legacy, no per-cell failure field) | {unclassified} |")
        lines.append("")

    lines += [
        f"Infrastructure failure rate per arm/provider (threshold ≤ "
        f"{INTEGRITY_THRESHOLDS['infrastructure_rate']:.0%}):", "",
        "| model | arm | cells | infrastructure | rate |",
        "|---|---|---|---|---|",
    ]
    for model, entry in summary["infrastructure_rate_by_model_arm"].items():
        for arm, stats in entry.items():
            rate = ("unknown" if stats["rate"] is None
                    else f"{stats['rate']:.1%}")
            lines.append(
                f"| {model} | {arm} | {stats['cells']} | "
                f"{stats['infrastructure_failures']} | {rate} |")
    lines += [
        "", f"Arm imbalance per model (threshold ≤ "
        f"{INTEGRITY_THRESHOLDS['arm_imbalance_cells']} cells):", "",
    ]
    for model, entry in summary["arm_imbalance_by_model"].items():
        arms = ", ".join(f"{arm}={n}"
                         for arm, n in entry["cells_by_arm"].items())
        lines.append(f"- {model}: {arms} → imbalance {entry['imbalance']}")

    budget = summary.get("budget") or {}
    if budget.get("arm_sampling") or budget.get("budget_env"):
        lines += [
            "", "Budget as recorded (quoted, never re-derived):", "",
            f"- `arm_sampling`: `{json.dumps(budget.get('arm_sampling'))}`",
            f"- `budget_env`: `{json.dumps(budget.get('budget_env'))}`",
        ]
    if summary["warnings"]:
        lines += ["", "Threshold warnings (plan §5):", ""]
        lines += [f"- WARNING: {w}" for w in summary["warnings"]]
    else:
        lines += [
            "", "No threshold breaches: infrastructure rate and arm "
            "imbalance are within the plan §5 limits.", "",
        ]
    lines.append("")
    return lines


def aggregate_report(runs: list[dict], profile: str, stamp: str, binary: str, *,
                     arm_sampling=None, budget_env=None) -> str:
    """Render the campaign report.md from result rows.

    Shared by the live campaign and `--report-only` so a re-aggregation can
    never drift from the run-time one. Rows whose generation timed out carry
    `wall_s = None`; they count as 0 s here instead of poisoning the sum.

    v3 campaign rows carry a layer-(d) `method_steps_pass` verdict; v1/v2
    rows do not, so the v2 report (three-layer decomposition) stays
    byte-identical. Layer (d) is a named-step text proxy, stated as such
    in the v3 report.

    OPT-11: when the campaign carries a NEW-CAPTURE marker — a recorded
    `arm_sampling` block (#1537) or any per-cell `failure` object — an
    "## Integrity summary" section is appended (systematic plan §4.6).
    The gate deliberately does NOT key on `budget_env`: that field has
    been recorded since the v3 harness itself, so a frozen v1/v2/v3
    dataset carries it and must render exactly as before — re-aggregating
    a frozen dataset stays byte-identical and never writes a changed
    report into its campaign dir. `budget_env` is quoted INSIDE the
    section whenever the section fires.
    """
    # A row's layer-(d) verdict marks a v3 campaign; absent on v1/v2 rows.
    has_method_steps = any("method_steps_pass" in r for r in runs)
    if has_method_steps:
        judge_summary = (
            "(a) gates → (b) gates + named-tool fidelity → (c) gates + "
            "fidelity + method guard → (d) gates + fidelity + method steps "
            "+ method guard; the primary outcome is layer (d)"
        )
    else:
        judge_summary = (
            "(a) gates → (b) gates + named-tool fidelity → (c) gates + "
            "fidelity + method guard; the primary outcome is layer (c)"
        )
    lines = ["# AI generation benchmark report", "",
             f"Stamp: `{stamp}` · binary: `{binary}` · judge: {judge_summary}",
             ""]
    if not any("method_guard_pass" in r for r in runs):
        # Historical rows were judged before the v2 method guard existed.
        # Say so instead of presenting layer (c) as if it had been applied.
        lines += [
            "> Legacy rows carry no explicit method-guard verdict "
            "(judge v1: gates + fidelity); layer (c) equals layer (b).",
            "",
        ]
    elif not any(r.get("forbids") for r in runs):
        # A fixture can be run with the new harness without declaring any
        # forbidden method (e.g. the v1 fixture). Layer (c) is then a no-op
        # on every cell; state it rather than implying the guard filtered.
        lines += [
            "> No intent in this campaign declares a forbidden method; "
            "layer (c) equals layer (b).",
            "",
        ]
    if has_method_steps:
        lines += [
            "> Layer (d) certifies that each named method step's keyword "
            "appears in the artifact (boundary-aware text match); a comment "
            "or an `echo` can satisfy a step. It is a proxy, not execution "
            "or scientific proof.",
            "",
        ]
    groups: dict[tuple, list] = {}
    for r in runs:
        groups.setdefault((r["model"], r["variant"]), []).append(r)
    for (model, variant), rs in sorted(groups.items()):
        n = len(rs)
        # Vague intents are reported on their own row and never compared
        # against the specified tiers (README reporting contract). They are
        # excluded from every tier aggregate below.
        specified = [r for r in rs if not r.get("vague")]
        vague = [r for r in rs if r.get("vague")]
        gen_n = sum(r["generated"] for r in rs)
        tok_in = sum(r["input_tokens"] for r in rs)
        tok_out = sum(r["output_tokens"] for r in rs)
        wall = [r.get("wall_s") or 0 for r in rs]
        cost = sum(r["est_cost_usd"] for r in rs)

        def gate_counts(subset: list[dict]) -> dict[str, int]:
            return {
                "n": len(subset),
                "v": sum(r["gates"].get("validate", {}).get("pass", False) for r in subset),
                "d": sum(r["gates"].get("dry-run", {}).get("pass", False) for r in subset),
                "l": sum(r["gates"].get("lint", {}).get("pass", False) for r in subset),
                "all": sum(r["all_gates_pass"] for r in subset),
                "fid": sum(r["fidelity_pass"] for r in subset),
                "gf": sum(r["all_gates_pass"] and r["fidelity_pass"] for r in subset),
                "guard": sum(r.get("method_guard_pass", True) for r in subset),
                "steps": sum(r.get("method_steps_pass", True) for r in subset),
                "blocked": sum(
                    r["all_gates_pass"] and r["fidelity_pass"]
                    and not r.get("method_guard_pass", True)
                    for r in subset
                ),
                "blocked_steps": sum(
                    r["all_gates_pass"] and r["fidelity_pass"]
                    and r.get("method_guard_pass", True)
                    and not r.get("method_steps_pass", True)
                    for r in subset
                ),
                # Layer (c): for v3 rows this is no longer `success`, which
                # accumulates layer (d); v1/v2 rows have no steps to fail,
                # so c == ok there.
                "c": sum(
                    r["all_gates_pass"] and r["fidelity_pass"]
                    and r.get("method_guard_pass", True)
                    for r in subset
                ),
                "ok": sum(r["success"] for r in subset),
            }

        spec = gate_counts(specified)
        total = gate_counts(rs)
        success_label = ("gates ∧ fidelity ∧ method steps ∧ method guard"
                         if has_method_steps else
                         "gates ∧ fidelity ∧ method guard")

        def line(label: str, c: dict[str, int]) -> str:
            denom = max(c["n"], 1)
            return (
                f"- gate pass@1 ({label}): validate {c['v']}/{c['n']}, "
                f"dry-run {c['d']}/{c['n']}, lint {c['l']}/{c['n']}, "
                f"**all-gates {c['all']}/{c['n']}** ({c['all'] / denom:.0%}); "
                f"fidelity {c['fid']}/{c['n']}; "
                f"**success ({success_label}) {c['ok']}/{c['n']}** "
                f"({c['ok'] / denom:.0%})"
            )

        def decomposition(label: str, c: dict[str, int]) -> str:
            denom = max(c["n"], 1)
            if has_method_steps:
                return (
                    f"- success decomposition ({label}): "
                    f"(a) gates only {c['all']}/{c['n']} "
                    f"({c['all'] / denom:.0%}); "
                    f"(b) gates + fidelity {c['gf']}/{c['n']} "
                    f"({c['gf'] / denom:.0%}); "
                    f"(c) gates + fidelity + method guard {c['c']}/{c['n']} "
                    f"({c['c'] / denom:.0%}); "
                    f"(d) gates + fidelity + method steps + method guard "
                    f"{c['ok']}/{c['n']} ({c['ok'] / denom:.0%}). "
                    f"Method guard: {c['guard']}/{c['n']} pass; "
                    f"{c['blocked']}/{c['n']} cell(s) reach layer (b) and fail "
                    "the guard (steps not evaluated); "
                    f"method steps: {c['steps']}/{c['n']} pass; "
                    f"{c['blocked_steps']}/{c['n']} cell(s) reach layer (c) "
                    "and fail only the method steps"
                )
            return (
                f"- success decomposition ({label}): "
                f"(a) gates only {c['all']}/{c['n']} "
                f"({c['all'] / denom:.0%}); "
                f"(b) gates + fidelity {c['gf']}/{c['n']} "
                f"({c['gf'] / denom:.0%}); "
                f"(c) gates + fidelity + method guard {c['ok']}/{c['n']} "
                f"({c['ok'] / denom:.0%}). "
                f"Method guard: {c['guard']}/{c['n']} pass; "
                f"{c['blocked']}/{c['n']} cell(s) reach layer (b) and fail "
                "only the guard"
            )

        lines += [
            f"## {model} / {variant} / profile={profile}", "",
            f"- runs: {n} (specified {spec['n']} + vague {len(vague)}), "
            f"generated: {gen_n}",
        ]
        if specified:
            lines.append(line("specified intents; vague excluded", spec))
            lines.append(decomposition("specified intents; vague excluded", spec))
        if vague:
            lines.append(line("all cells incl. vague", total))
            lines.append(decomposition("all cells incl. vague", total))
        lines += [
            f"- tokens (all cells): in {tok_in:,} / out {tok_out:,} "
            f"(mean {tok_in // max(n, 1):,}/{tok_out // max(n, 1):,} per run)",
            f"- est. cost: ${cost:.4f} (price table {PRICE_PER_MTOK.get(model, PRICE_PER_MTOK['*'])}/Mtok)",
            f"- wall: mean {sum(wall) / max(n, 1):.0f}s, max {max(wall or [0]):.0f}s",
            "",
            f"| tier (specified only) | success ({success_label}) | runs |",
            "|---|---|---|",
        ]
        for tier in ("easy", "medium", "hard"):
            trs = [r for r in specified if r["tier"] == tier]
            if trs:
                tp = sum(r["success"] for r in trs)
                lines.append(f"| {tier} | {tp}/{len(trs)} | {len(trs)} |")
        if vague:
            vp = sum(r["success"] for r in vague)
            lines.append(
                f"| vague (separate; not compared to tiers) | "
                f"{vp}/{len(vague)} | {len(vague)} |"
            )
        if has_method_steps:
            lines += [
                "",
                "| intent | tier | gates | fidelity | method guard | method steps | tok in | tok out | wall s | note |",
                "|---|---|---|---|---|---|---|---|---|---|",
            ]
        else:
            lines += [
                "",
                "| intent | tier | gates | fidelity | method guard | tok in | tok out | wall s | note |",
                "|---|---|---|---|---|---|---|---|---|",
            ]
        for r in rs:
            note = r.get("error") or ""
            if r["missing_required_tools"]:
                note = (note + " missing:" + ",".join(r["missing_required_tools"])).strip()
            forbidden = r.get("method_forbidden") or []
            if forbidden:
                note = (note + " forbidden:" + ",".join(forbidden)).strip()
            if r.get("method_steps_missing"):
                note = (note + " missing-steps:"
                        + ",".join(r["method_steps_missing"])).strip()
            guard = ("—" if not r.get("forbids")
                     else "✅" if r.get("method_guard_pass", True) else "❌")
            if has_method_steps:
                steps = ("—" if not r.get("method_steps")
                         else "✅" if r.get("method_steps_pass", True) else "❌")
                lines.append(
                    f"| {r['intent_id']} | {r['tier']} | "
                    f"{'✅' if r['all_gates_pass'] else '❌'} | "
                    f"{'✅' if r['fidelity_pass'] else '❌'} | {guard} | "
                    f"{steps} | "
                    f"{r['input_tokens']:,} | {r['output_tokens']:,} | "
                    f"{r.get('wall_s', '')} | {note[:60]} |")
            else:
                lines.append(
                    f"| {r['intent_id']} | {r['tier']} | "
                    f"{'✅' if r['all_gates_pass'] else '❌'} | "
                    f"{'✅' if r['fidelity_pass'] else '❌'} | {guard} | "
                    f"{r['input_tokens']:,} | {r['output_tokens']:,} | "
                    f"{r.get('wall_s', '')} | {note[:60]} |")
        lines.append("")
    # New-capture markers ONLY (see the docstring): arm_sampling exists on
    # post-#1537 datasets, per-cell failure on post-OPT-11 ones. budget_env
    # predates both (the v3 harness records it), so it must never fire the
    # gate — otherwise --report-only would rewrite a frozen v3 report.
    if arm_sampling is not None or any("failure" in r for r in runs):
        lines += render_integrity_summary(integrity_summary(
            runs, arm_sampling=arm_sampling, budget_env=budget_env))
    return "\n".join(lines)


def sha256_file(path: Path) -> str | None:
    """Content hash for the campaign manifest (binary, harness, intents)."""
    try:
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1 << 20), b""):
                digest.update(chunk)
        return f"sha256:{digest.hexdigest()}"
    except OSError:
        return None


def binary_identity(binary_path: Path) -> dict:
    """Launch-time binary identity (OPT-11, systematic plan §4.5).

    Hashed and stamped ONCE at campaign start, not at results.json write
    time: a rebuild that lands mid-campaign cannot silently change what
    later cells ran — the v3 campaign could only prove its binary
    stability forensically after the fact. ``mtime_ns`` travels beside the
    digest so a same-size touch is visible too.
    """
    return {
        "sha256": sha256_file(binary_path),
        "mtime_ns": (binary_path.stat().st_mtime_ns
                     if binary_path.is_file() else None),
    }


def planned_cells(models: list[str], variants: list[str],
                  intents: list[dict], seeds: int,
                  order: str = "serial") -> list[tuple[str, str, dict, int]]:
    """Build the campaign cell list in the frozen run order.

    ``serial`` is the historical model -> arm -> intent -> seed order.
    ``interleaved`` keeps each intent's three arms adjacent
    (model -> intent -> seed -> arm) so a provider outage cannot remove a
    contiguous tail of one arm — the 2026-11-28 campaign failure mode.
    """
    if order == "serial":
        return [
            (model, variant, spec, seed)
            for model in models
            for variant in variants
            for spec in intents
            for seed in range(1, seeds + 1)
        ]
    if order == "interleaved":
        return [
            (model, variant, spec, seed)
            for model in models
            for spec in intents
            for seed in range(1, seeds + 1)
            for variant in variants
        ]
    raise ValueError(f"unknown run order: {order}")


def cell_plan_digest(cells: list[tuple[str, str, dict, int]]) -> str:
    """Stable digest of the exact campaign cell plan."""
    payload = [[model, variant, spec["id"], seed]
               for model, variant, spec, seed in cells]
    digest = hashlib.sha256(
        json.dumps(payload, separators=(",", ":")).encode()
    ).hexdigest()
    return f"sha256:{digest}"


BUDGET_ENV_VARS = (
    "OXO_FLOW_AI_TIMEOUT_SECS",
    "OXO_FLOW_AI_MAX_TOKENS",
    "OXO_FLOW_AI_CONTEXT_TOKENS",
)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--intents", default=None,
                    help="explicit intent-set path (overrides --intents-version); "
                         "the campaign records its SHA-256")
    ap.add_argument("--intents-version", default=DEFAULT_INTENT_VERSION,
                    choices=sorted(INTENT_SETS),
                    help="frozen intent set: v2 (default for new campaigns) or "
                         "v1 (the historical 2026-11-28 fixture)")
    ap.add_argument("--order", default="serial", choices=["serial", "interleaved"],
                    help="cell run order: serial (historical model->arm->intent"
                         "->seed) or interleaved (model->intent->seed->arm), so "
                         "a provider outage cannot remove one arm's contiguous "
                         "tail. New campaigns should pin interleaved")
    ap.add_argument("--out", default=None,
                    help="results directory (default: results/<stamp>)")
    ap.add_argument("--report-only", default=None, metavar="RESULTS_JSON",
                    help="rebuild report.md from an existing results.json "
                         "without calling any provider (reuses the campaign "
                         "aggregation; nothing else runs)")
    ap.add_argument("--integrity-summary", default=None, metavar="RESULTS_JSON",
                    help="print the OPT-11 integrity summary (failure-class "
                         "counts, infrastructure rate per arm/provider, arm "
                         "imbalance, recorded budget) for an existing "
                         "results.json as JSON and exit; no provider call")
    ap.add_argument("--variants", default="unconstrained,syntax-only,full-contract")
    ap.add_argument("--models", default="",
                    help="comma list; default: the resolved provider's model")
    ap.add_argument("--creds-from", default="auto", choices=["auto", "env", "config"],
                    help="credential source: env (ANTHROPIC_*), config "
                         "(~/.oxo-flow/ai_config.json), or auto (env first, "
                         "then config). A governed campaign pins `config` so "
                         "an ambient agent token cannot be spent (#1395)")
    ap.add_argument("--arm-a-protocol", default="auto",
                    choices=["auto", "anthropic", "openai"],
                    help="wire protocol for the bare Arm A prompt: auto follows "
                         "the resolved provider (claude -> anthropic, else an "
                         "OpenAI-compatible chat-completions path)")
    ap.add_argument("--campaign-note", default="",
                    help="free-text label recorded in results.json (no secrets)")
    ap.add_argument("--filter", default="", help="comma list of intent ids to include")
    ap.add_argument("--max-retries", type=int, default=None,
                    help="override the CLI tool-loop budget (--ai-max-retries); "
                         "default: whatever the binary's shipped [ai] max_retries is")
    ap.add_argument("--seeds", type=int, default=1,
                    help="repeat every cell N times (sampling variance; report is "
                         "per-intent pass-rate across seeds)")
    ap.add_argument("--binary", default=None,
                    help="pin the CLI binary for the whole campaign (default: "
                         "find_binary()); use when code may be rebuilt mid-run")
    ap.add_argument("--attempts", type=int, default=1,
                    help="fresh-draw attempts per run (--ai-attempts); pass@k "
                         "with early exit — attempt 2..N is only paid on failures")
    ap.add_argument("--profile", default="compact", choices=["compact", "full"],
                    help="team profile to benchmark (compact = single agent + "
                         "gates; full = Scientist Team roles; full needs a binary "
                         "that supports --ai-team-profile)")
    ap.add_argument("--timeout", type=float, default=900, help="per-generation timeout (s)")
    ap.add_argument("--sleep", type=float, default=1.0, help="pause between runs (s)")
    args = ap.parse_args()

    if args.integrity_summary:
        # OPT-11: integrity summary over an existing results.json (frozen
        # v1/v2/v3 datasets included — their legacy rows report as
        # `unclassified`, never guessed). Read-only; no provider call.
        src = Path(args.integrity_summary)
        payload = json.loads(src.read_text())
        print(json.dumps(integrity_summary(
            payload["runs"],
            arm_sampling=payload.get("arm_sampling"),
            budget_env=payload.get("budget_env"),
        ), indent=2))
        return

    if args.report_only:
        # Re-aggregate an existing campaign without a provider call: repairs
        # a report lost to a mid-run crash or left stale by rejudge.py.
        src = Path(args.report_only)
        payload = json.loads(src.read_text())
        dst = src.parent / "report.md"
        dst.write_text(aggregate_report(
            payload["runs"],
            profile=payload.get("profile", "compact"),
            stamp=payload.get("stamp", src.parent.name),
            binary=payload.get("binary", "unknown"),
            # Additive: the integrity gate fires on new-capture markers
            # only (arm_sampling / per-cell failure). A frozen v1/v2/v3
            # payload carries budget_env but neither marker, so its report
            # stays byte-identical; a post-#1537 payload renders the same
            # section its live run rendered.
            arm_sampling=payload.get("arm_sampling"),
            budget_env=payload.get("budget_env"),
        ))
        print(f"report rebuilt: {dst}")
        return

    creds = load_credentials(args.creds_from)
    binary = args.binary or find_binary()
    if not (Path(binary).is_file() or shutil.which(binary)):
        sys.exit(f"--binary {binary} does not exist")
    binary_path = Path(binary) if Path(binary).is_file() else Path(shutil.which(binary))
    # OPT-11 (systematic plan §4.5): the binary is hashed at LAUNCH; the
    # recorded digest is what the campaign actually ran, not what the file
    # happened to be when the last cell finished.
    binary_id = binary_identity(binary_path)
    default_model = creds["model"]
    models = [m for m in args.models.split(",") if m] or [default_model]
    variants = [v for v in args.variants.split(",") if v]
    unknown = [v for v in variants if v not in ARMS]
    if unknown:
        sys.exit(f"unknown variant(s): {', '.join(unknown)} "
                 f"(expected one of {', '.join(ARMS)})")

    if args.intents:
        intents_path = Path(args.intents)
        intents_version = "custom"
    else:
        intents_version = args.intents_version
        intents_path = INTENT_SETS[intents_version]
    try:
        payload = load_intents(
            intents_path, forbid_duplicate_recipes=(intents_version == "v2")
        )
    except (OSError, ValueError) as exc:
        sys.exit(f"invalid intent set {intents_path}: {exc}")
    if intents_version == "v2":
        # The v2 fixture's audit corrections are part of the frozen
        # contract: canonical spellings, requires/text alignment, and the
        # narrow per-intent wrong-method guard.
        alignment = validate_requires_alignment(payload["intents"])
        if alignment:
            sys.exit("invalid v2 intent set:\n  " + "\n  ".join(alignment))
        method_guard = validate_forbidden_methods(payload["intents"])
        if method_guard:
            sys.exit("invalid v2 method guard:\n  " + "\n  ".join(method_guard))
    # The judge version is a property of the loaded fixture: any declared
    # method step makes it judge v3 (layer (d) is then primary), even when a
    # later --filter drops the step-declaring intents from this campaign.
    method_steps_declared = any(
        row.get("method_steps") for row in payload["intents"]
    )
    intents = payload["intents"]
    if args.filter:
        keep = {x.strip() for x in args.filter.split(",")}
        intents = [i for i in intents if i["id"] in keep]

    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    started_at = datetime.now(timezone.utc).isoformat()
    out_dir = Path(args.out).resolve() if args.out \
        else Path(__file__).resolve().parent / "results" / stamp
    out_dir.mkdir(parents=True, exist_ok=True)

    runs = []
    cells = planned_cells(models, variants, intents, args.seeds, args.order)
    total = len(cells)
    print(f"benchmark: {len(intents)} intents x {len(models)} model(s) x "
          f"{len(variants)} variant(s) x {args.seeds} seed(s) = {total} runs "
          f"({args.order} order, intent set {intents_version}) -> {out_dir}")
    for done, (model, variant, spec, seed) in enumerate(cells, start=1):
        seed_tag = "" if args.seeds == 1 else f"__s{seed}"
        run_dir = out_dir / f"{model}__{variant}__{spec['id']}{seed_tag}"
        run_dir.mkdir(parents=True, exist_ok=True)
        print(f"[{done}/{total}] {model} / {variant} / {spec['id']}"
              f"{seed_tag} ...", flush=True)
        cell_started = datetime.now(timezone.utc).isoformat()
        gen = run_generation(variant, spec["intent"], model, run_dir,
                             creds, binary, args)
        wf = run_dir / "workflow.oxoflow"
        if not wf.exists():
            alt = sorted(run_dir.rglob("*.oxoflow"))
            if alt:
                wf.write_text(alt[0].read_text())
            else:
                wf = None
        gates = run_gates(binary, wf, run_dir) if wf else {}
        # One shared judging implementation for the live loop and the
        # provider-free negative controls. Fidelity normalizes
        # case/separators (fastq_screen == fastq-screen == FastQ Screen)
        # and accepts documented aliases; `picard|gatk` alternates cover
        # tools GATK4 absorbed. The method guard is the narrow, optional
        # `forbids` layer on top (v2).
        judgment = judge_workflow(
            wf.read_text() if wf else "", spec, gates
        )
        missing_tools = judgment["missing_required_tools"]
        # v3 campaign rows record the declared method steps and their layer
        # (d) verdict; v2 rows omit these keys so their results.json shape
        # (and report.md) stays exactly as before.
        method_fields = ({
            "method_steps": spec.get("method_steps", []),
            "method_steps_pass": judgment["method_steps_pass"],
            "method_steps_missing": judgment["method_steps_missing"],
        } if method_steps_declared else {})
        result = {
            "intent_id": spec["id"], "tier": spec["tier"],
            "domain": spec["domain"], "model": model, "variant": variant,
            "seed": seed, "vague": spec.get("vague", False),
            "profile": args.profile,
            "forbids": spec.get("forbids", []),
            "started_at": cell_started,
            "finished_at": datetime.now(timezone.utc).isoformat(),
            **gen,
            "gates": gates,
            "all_gates_pass": judgment["gates_only_pass"],
            "missing_required_tools": missing_tools,
            "fidelity_pass": judgment["fidelity_pass"],
            "method_forbidden": judgment["method_forbidden"],
            "method_guard_pass": judgment["method_guard_pass"],
            **method_fields,
            "success": judgment["success"],
            "workflow_file": str(wf) if wf else None,
            "est_cost_usd": round(cost_usd(model, gen["input_tokens"],
                                           gen["output_tokens"]), 5),
        }
        (run_dir / "result.json").write_text(json.dumps(result, indent=2))
        runs.append(result)
        steps_summary = (
            "steps=" + ("OK" if result["method_steps_pass"] else
                        "MISSING:" + ",".join(result["method_steps_missing"]))
            + " " if method_steps_declared else ""
        )
        print(f"    generated={result['generated']} "
              f"gates={'PASS' if result['all_gates_pass'] else 'FAIL'} "
              f"fidelity={'OK' if result['fidelity_pass'] else 'MISSING:' + ','.join(missing_tools)} "
              f"guard={'OFF' if not result['forbids'] else ('OK' if result['method_guard_pass'] else 'FORBIDDEN:' + ','.join(result['method_forbidden']))} "
              f"{steps_summary}"
              f"tok(in/out)={result['input_tokens']}/{result['output_tokens']} "
              f"wall={result.get('wall_s')}s", flush=True)
        time.sleep(args.sleep)

    # OPT-12 (#1520): the per-arm sampling budget/temperature as actually
    # applied, so a dataset self-describes the surface the v3 A-arm
    # headline bundles instead of re-deriving it from harness source.
    # Additive and informational — the analysis gate reads budget_env
    # only. OPT-11's integrity summary quotes this block forward.
    arm_sampling = {
        "unconstrained": {
            "max_tokens": frozen_output_budget(),
            "temperature": ARM_A_TEMPERATURE,
        },
        "syntax-only": dict(ENGINE_ARM_SAMPLING),
        "full-contract": dict(ENGINE_ARM_SAMPLING),
    }
    # The engine budget env as actually exported: carried into results.json
    # AND quoted by the report's integrity summary (built once, used twice).
    budget_env = {key: os.environ[key] for key in BUDGET_ENV_VARS
                  if os.environ.get(key)}

    (out_dir / "results.json").write_text(json.dumps({
        "stamp": stamp,
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "started_at": started_at,
        "finished_at": datetime.now(timezone.utc).isoformat(),
        "campaign_note": args.campaign_note,
        "creds_source": args.creds_from,
        "provider": creds["provider"],
        "arm_a_protocol": resolve_arm_a_protocol(args.arm_a_protocol,
                                                 creds["provider"]),
        "binary": binary,
        # §4.5: launch-time identity (hash + mtime), stamped once at start.
        "binary_sha256": binary_id["sha256"],
        "binary_mtime_ns": binary_id["mtime_ns"],
        "harness_sha256": sha256_file(Path(__file__).resolve()),
        "intents_file": intents_path.name,
        "intents_version": intents_version,
        "intents_sha256": sha256_file(intents_path),
        # The judge's declared scope travels with the campaign: layer (c) is
        # the v2 primary outcome, layer (d) (method steps) the v3 one;
        # `method_guard` lists every intent that declares a forbidden
        # method, and v3 metadata also maps each intent's declared steps.
        "judge": judge_metadata(intents,
                                method_steps_declared=method_steps_declared),
        "run_order": args.order,
        "cell_plan_sha256": cell_plan_digest(cells),
        "budget_env": budget_env,
        # OPT-12 (#1520): the per-arm sampling budget/temperature as actually
        # applied, so a dataset self-describes the surface the v3 A-arm
        # headline bundles instead of re-deriving it from harness source.
        # Additive and informational — the analysis gate reads budget_env
        # only. OPT-11's integrity summary quotes this block forward.
        "arm_sampling": arm_sampling,
        "default_model": default_model,
        "max_retries": args.max_retries,
        "seeds": args.seeds,
        "attempts": args.attempts,
        "profile": args.profile,
        "runs": runs,
    }, indent=2))

    (out_dir / "report.md").write_text(aggregate_report(
        runs, profile=args.profile, stamp=stamp, binary=binary,
        arm_sampling=arm_sampling, budget_env=budget_env))
    print(f"\ndone: {out_dir / 'report.md'}")


if __name__ == "__main__":
    main()
