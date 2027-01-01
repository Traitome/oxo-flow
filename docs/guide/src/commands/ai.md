# `oxo-flow ai`

AI status, self-test, setup, and three-layer workflow explanation.

```bash
oxo-flow ai                 # quick status: provider, model, endpoint, sessions
oxo-flow ai test            # full self-test (provider round-trip)
oxo-flow ai setup           # interactive provider configuration wizard
oxo-flow ai explain wf.oxoflow
```

## Self-test exit semantics (`ai test`)

`ai test` runs three checks — connectivity (`OK`), workflow generation
(TOML containing `[workflow]` and `[[rules]]`), and a checklist audit of a
small two-rule workflow — and **exits 0 only when all three checks PASS**:

- A reply is **PASS** only when it starts with the word `PASS` (e.g. `PASS`
  or `PASS — ...`) and carries no un-negated FAIL-family verdict word.
  `PASSED` and `This run did NOT PASS` do **not** pass.
- A FAIL-family verdict word — `fail`, `fails`, `failed`, or `failure` as a
  whole word, case-insensitive (the checklist prompt asks for
  `FAIL: <reason>`) — is a failure: `FAIL: ...`, `FAILED: ...`, and
  `Failure: ...` all classify as FAIL. `_` is a word character, so
  identifiers such as `fail_safe` are one word and never a verdict;
  hyphenated `fail-fast` still counts. A negation directly before the word in
  the same clause (`PASS — no FAIL`, `no failed checks`) does not count.
- Anything else is a **WARN** — not a pass. Any FAIL, WARN, or provider
  error makes the command exit non-zero with
  `Self-test failed: N/3 passed, F failed, W warning(s).`; only a clean run
  prints `All 3 tests passed.`
- A provider call error prints the sanitized reason (category only — no
  endpoint URL or upstream body) and exits non-zero.

The analysis check sends a schema checklist (`[workflow]` with `name`,
`[[rules]]`, per-rule `name`/`output`/`shell`, dependency wiring, and
`[rules.resources]` with `threads`/`memory`) so a model has an auditable
contract instead of guessing. The audited workflow has two rules wired both
ways — an explicit `depends_on` and a matching input/output file — so the
dependency item is actually verifiable; a single-rule workflow has no
dependency to declare and the checklist says so explicitly.

## Setup probe exit semantics (`ai setup`)

After saving the configuration, the interactive `ai setup` wizard runs a
connectivity probe against the saved provider. A failed probe prints the
sanitized reason (category only — e.g. `Failed (provider error (HTTP 502))`,
never the endpoint URL or upstream response body) and **exits non-zero**,
matching `oxo-flow ai` and `oxo-flow ai test`; the configuration is still
saved before the probe runs.

## Options

| Option | Short | Description |
|---|---|---|
| `--step <RULE>` | — | Explain a single rule by name (with `explain`) |
| `--level <LEVEL>` | — | Explanation depth (with `explain`): `beginner` (default — jargon is defined) or `expert` (parameter-level, efficiency-focused) |
| `--json` | — | Machine-readable JSON output (with `explain`): the deterministic skeleton plus model-written prose fields |

## The three-layer explanation (`ai explain`)

1. **Overview** — what the workflow does, in plain language.
2. **Per-step detail** — every rule, its role, and how steps connect.
3. **Scientific review** — deterministic evidence-backed constraints
   (the same preflight rules `dry-run` prints) grounded to rule text, plus
   model-written prose. The grounding is deterministic — the model only
   writes prose around machine-derived facts.

### Per-rule grounding

Each rule is grounded from **its own** name, description, and shell — not
from the workflow-wide domain list. That keeps the steps distinct: in a
WGS germline workflow, alignment rules (`bwa_mem2_align`,
`mark_duplicates`, `base_recalibration`) ground on `wgs-alignment`,
calling/VQSR rules on `variant-calling`, and `annotate_variants` on
`variant-annotation`; a rule whose own domain has no graph node (e.g.
`fastp_qc`, read-qc) stays ungrounded instead of inheriting the workflow's
dominant node. Workflow-wide domains are only a last resort for a rule that
names no domain at all.

- Tool matching requires **whole shell tokens** for short acronyms
  (`VEP`, `STAR`), so `--native-pair-hmm-threads` no longer matches `VEP`,
  while longer names (`BWA-MEM`, `GATK HaplotypeCaller`, …) match as
  substrings. The tool table covers the GATK best-practice steps
  (`GATK MarkDuplicates`, `GATK BaseRecalibrator`, `GATK ApplyBQSR`,
  `GATK CombineGVCFs`, `GATK GenotypeGVCFs`, `GATK VariantRecalibrator`,
  `GATK ApplyVQSR`).
- Skill matches are filtered to the rule's own domain family (with
  related-family groups such as `read-qc`/`read-alignment`), so
  `base_recalibration` no longer attaches clinical ACMG/ClinVar skills and
  `combine_gvcfs` no longer attaches MAGMA.
- Graph transition rows are structured entries only (`← ...` upstream,
  `→ ...` downstream) — the `Transitions:` header label is never a row.
- Rule names ground on an **exact** normalized node id/name, never a
  substring hit, and tool hints are scored across all matched tools: a rule
  named `align` with `bwa mem … | samtools sort` grounds on `wgs-alignment`,
  and `samtools mpileup … | bcftools call` on `variant-calling` instead of
  the first tool seen. Shared tools follow assay context: `MACS2` on
  `atacseq` for ATAC-seq (else `chipseq`), and `STAR` with `--soloType` or
  `--soloFeatures` on `starsolo` (else `rnaseq-alignment`).
- Domain keywords are token-aware: `fastqc` no longer implies
  `read-alignment`, short acronyms need whole tokens, STARsolo / 10x /
  cellranger cues add `single-cell`, `peak` is `chip-seq` unless ATAC
  context promotes it, and workflow-level domains see rule descriptions.
- A pipeline-graph node without an overview renders without a dangling
  dash (just the node name and id, no trailing separator).
- `--step RULE` keeps the rule's real execution-order position (the
  `order` field does not restart at 1).

### Failure archive and sanitized notes

When the provider call fails, `ai explain` still degrades to the skeleton
and exits 0, but the archived session and the stderr note are honest:

- The session records `outcome: "Failed"` with the **sanitized** reason
  (category only, e.g. `provider error (HTTP 500)` — never the endpoint
  URL or upstream response body), the workflow path, and the transcript.
  Successful sessions archive the full exchange — `[system, user,
  assistant]`, or `[system, user, assistant, user, assistant]` when the
  corrective retry ran — with roles strictly alternating.
- The stderr note names the sanitized reason; a failed JSON retry does the
  same.
- In `--json` mode stdout starts with `{` (no leading newline) on every
  path — success, degraded, or failed retry — so it pipes straight into a
  JSON parser.

## Degraded mode

`ai explain` never hard-fails on the model: when the provider is
unreachable, errors, or is explicitly disabled, it emits the
**deterministic grounding skeleton** (workflow identity, per-step
order/description/tools/inputs/outputs/resources, and the knowledge-base
grounding) with a note on stderr, and **exits 0**. The skeleton is the
same data the model would have received — verification data, not
hallucination — so scripts can rely on the JSON contract in every state.

- `OXO_FLOW_AI_PROVIDER=disabled` explicitly disables the model and
  overrides any saved provider configuration: the skeleton is emitted
  with a "disabled" note and exit 0.
- A failed provider call (dead endpoint, quota, timeout) degrades the
  same way, with the sanitized reason in the note.
- A malformed JSON reply gets one corrective retry: the reply is echoed
  back as an assistant turn before the retry directive, so strict
  role-alternation providers (Anthropic) accept the request.

## Embedded knowledge freshness

`oxo-flow ai` reports how fresh the eight embedded knowledge sources are
(Bioconda, bio.tools, commercial tools, EDAM ontology, nf-core modules,
pipeline graph, skillgraph docs, bioSkills library) in a **Knowledge
freshness** section: per-source record count, generation date, staleness in
days, and whether the source is auto-updated (`auto`) or manually curated
(`manual`):

```text
Knowledge freshness (example output from the 2027-01-01 knowledge refresh):
  bioconda_tools (auto) 6958 records, generated 2027-01-01 (1 day)
  biotools_overlay (auto) 1946 records, generated 2027-01-01 (1 day)
  commercial_tools (auto) 25 records, generated 2027-01-01 (1 day)
  edam_terms (auto) 839 records, generated 2027-01-01 (1 day)
  nfcore_modules (auto) 2222 records, generated 2027-01-01 (1 day)
  pipeline_graph (auto) 543 records, generated 2027-01-01 (1 day)
  skillgraph_docs (auto) 77 records, generated 2027-01-01 (1 day)
  skills_index (auto) 562 records, generated 2027-01-01 (1 day)
```

- Auto-updated sources older than 60 days are flagged `STALE` — the same
  threshold the release pipeline's staleness gate enforces, so a shipped
  binary never embeds auto-updated knowledge older than 60 days.
- `lookup_tool` responses carry the same data date and record count as a
  freshness note, so agents can weigh how current the embedded database is.
- See "Embedded Knowledge Freshness" in the
  [AI CLI reference](https://traitome.github.io/oxo-flow/latest/reference/ai-cli/)
  for the update cadence, the update GitHub Action, and the gate details.

## The `--ai` flag on other commands

One flag, a different action per command — the context is the command
itself:

| Command | What `--ai` does |
|---|---|
| `run --ai-recover` | AI error recovery: on rule failure, the model analyzes stderr and proposes a fix (note: this one is `--ai-recover`, not `--ai`) |
| `dry-run --ai` | Plain-language analysis of the workflow (scientific preflight findings passed to the model) |
| `validate --ai` | Semantic validation beyond structure — scientific plausibility checks |
| `lint --ai` | Semantic linting on top of the deterministic best-practice rules |
| `debug --ai` | Plain-language explanation of a rule's expanded shell command |
| `report --ai` | AI result interpretation — a summary of execution outcomes, caveats, and next steps |
| `template --ai` | Generate a workflow from a natural-language description (optionally grounded in `--from-url`/`--from-file` reference material) |
| `env create --ai` | Generate a conda/pixi environment spec from a natural-language description |

All AI features go through the configured provider (see `oxo-flow ai`);
deterministic behavior never depends on the model — AI output is
always additive prose or proposals, never silent engine decisions.

## How `template --ai` generates a workflow

`template --ai` runs the same generation agent as the web translate and
chat surfaces — one shared persona in `oxo-flow-ai`, one orchestrator
loop. The steps:

1. **Resolve the destination** — `-o` is parsed before anything is sent
   to the provider, so a bad output path fails cheaply. An existing
   destination is confirmed on an interactive terminal and refused in
   non-interactive sessions unless `--force` is passed, so a reviewed
   workflow is never clobbered silently and a refusal costs nothing.
2. **Gather context** — `--from-url` references are fetched through the
   SSRF-screened fetcher; `--from-file` files are read with bounded
   previews. Both enter the prompt as external reference material.
3. **Plan** — the shared persona's system prompt encodes the `.oxoflow`
   schema (single-brace templates, `[[rules]]` arrays, `depends_on`,
   version-pinned conda packages) and explicitly bans the wrong dialects
   models tend to drift into (`foreach`, `inputs = {...}` maps,
   `[resources]` sections). Domain-matched bioSkills and any activated
   `[ai] skills` are injected as prompt sections.
4. **Ground with tools** — the model queries the embedded knowledge
   bases on demand: `lookup_tool` for exact Bioconda names/versions,
   `lookup_skill`/`lookup_pipeline` for domain procedures and topologies,
   and `lookup_doc` for the full per-skill SKILL.md protocol document
   (Required Tools, canonical Workflow, caveats).
   Non-read-only tools (e.g. MCP tools from activated tool skills) ask
   for interactive approval on stderr before running; non-interactive
   sessions refuse them.
5. **Validate against the engine** — every draft is parsed by the core
   engine (`WorkflowConfig`). On failure the errors feed back to the
   model for correction; this loop is bounded by `--ai-max-retries`.
6. **Deliver** — the validated TOML is written atomically (staged temp
   file, fsync, rename over the destination), the three static gates
   (`validate` / `dry-run` / `lint`) can then confirm it, and the AI
   session (token usage, tool calls) is archived to the `ai_sessions/`
   directory of the resolved `.oxo-flow` data dir — the project-local
   `.oxo-flow/` when one exists, else `~/.oxo-flow/`.

### Correction budget and failure behavior

- `--ai-max-retries N` sizes the orchestrator's combined tool +
  correction-round budget (default from `[ai]` config, 10 when unset —
  knowledge lookups and the correction pass share the budget, exploration-
  heavy models spend 7–10 rounds before drafting, and the loop stops as
  soon as a draft validates). The flag accepts an integer 0-100 and rejects
  values outside that range at argument parsing. This is the
  **generation-side** budget; the
  recovery-side flag of the same name on `run`/`dry-run`/`resume` defaults
  to 1 and bounds failed-call recovery attempts instead (see
  [`run`](run.md#options)). When the first half of that budget burns on
  consecutive rounds whose assistant turns were pure tool calls (zero
  prose), the orchestrator nudges once: a warning rides the next tool
  result telling the model to consolidate what it has found and start
  producing the deliverable — measured on thinking-style backends whose
  draws otherwise spent every round on lookups and hit the cap with
  nothing written.
- `--ai-attempts N` is the fresh-draw budget **across** generations
  (best-of-N with early exit): every attempt starts from a new draw, the
  deterministic gates decide, and later attempts are only paid when
  earlier ones fail. Default 1.
- Before any model round is spent on a failed draft, mechanical error
  classes are repaired in code (e.g. a missing `[config]` declaration —
  [E005](../reference/glossary.md#diagnostic-codes)); only what the fixer cannot repair reaches the model.
- If the budget runs out after a pipeline was drafted, the command
  **degrades instead of discarding**: the generated TOML is extracted
  from the transcript and written with a prominent review warning —
  a paid-for artifact is never silently lost. Degraded delivery never
  writes structurally broken TOML. Extraction scans the transcript's
  toml-fenced drafts latest-first (correction rounds accumulate, and the
  last complete draft is the model's final word); a fenced candidate is
  accepted only when it parses as TOML and passes the structural floor
  (a `[workflow]` table plus every rule carrying a `shell`). A draft the
  model corrected by opening a fresh fence — without closing the stale
  one — cannot shadow the correction: the stray fence line closes the
  dangling draft and reopens. When no complete draft exists, a
  parseable-but-incomplete fenced fragment is kept as a best-effort
  fallback (still delivered under the review warning). With no closed
  fence at all (budget expired mid-block), the raw fallback from the
  first `[workflow]` line likewise only accepts a prefix that parses and
  passes the floor — an unterminated draft fails extraction, the
  artifact is not written, and the error explains why.
- Provider failures (auth, quota, network) fail fast with the **sanitized**
  reason (the attribution category only, e.g. `AI generation failed:
  provider error (HTTP 502)` — never the endpoint URL or upstream response
  body; the full detail stays on the DEBUG log). Team-profile stage
  failures (`task contract failed: …`, `review failed: …`) use the same
  category-only WARN wording.
  One carve-out: a transient transport failure (dropped connection,
  mid-transfer reset, a truncated non-2xx error body, or an empty-body
  transient gateway status such as 502/503/504 — the classic flakes
  where one request out of a healthy session dies) is retried twice
  with a short backoff before surfacing, since retrying is what a user
  would do. A response body that arrives under a 2xx status but fails
  to read or decode is terminal and never retried: the provider may
  already have completed and billed that generation, so it surfaces as
  a billed invalid response (`InvalidResponse`, terminal for the web
  fallback chain). Timeouts are not retried — they have their own knob
  (`OXO_FLOW_AI_TIMEOUT_SECS`) and a retry would deterministically
  re-timeout; a 2xx body timeout keeps the timeout classification.

### Scientist Team profile (opt-in)

`--ai-team-profile full` (or `[ai] team_profile = "full"`) wraps the same
generation agent in three extra roles: a **task contract** that
standardizes under-specified requests before generation, a deterministic
**Curator** brief that injects Bioconda candidates, domain procedures and
pipeline-graph transitions up front, and an **independent review** pass
whose blocking findings trigger exactly one regeneration. Compact remains
the default; the measured quality/cost trade-off lives in `eval/frontier/`
in the repository (see also
[AI CLI reference → Generation team profiles](https://traitome.github.io/oxo-flow/latest/reference/ai-cli/)).

### Generation tuning knobs

| Variable | Default | When to change |
|---|---|---|
| `OXO_FLOW_AI_MAX_TOKENS` | `16384` (Claude) / unset (OpenAI-compatible) | Calibrated for thinking-style backends (e.g. DeepSeek or GLM behind an Anthropic-compatible endpoint): reasoning blocks spend against this ceiling, and the old 4096 default was consumed before any TOML was produced. Non-thinking models keep ≥3× headroom (measured: 1.9k–4.4k output tokens per generation). Older first-party `claude-3-*` models cap `max_tokens` at 4096–8192 server-side — lower the knob when targeting them on the real api.anthropic.com. On OpenAI-compatible requests the `max_tokens` field is sent only when this variable is explicitly set (unset = the endpoint's default); the `openai-responses` backend follows the same explicit-only contract under the field name `max_output_tokens` |
| `OXO_FLOW_AI_CONTEXT_TOKENS` | unset | Declared full context window (e.g. `131072`) for a proxy fronting a smaller model: the output budget is clamped so estimated input plus output fits the window (1.5× safety factor, 4096-token margin, floored at 1024). Applies always on Claude and on OpenAI-compatible requests with an explicit `OXO_FLOW_AI_MAX_TOKENS`; unset disables clamping |
| `OXO_FLOW_AI_TIMEOUT_SECS` | `300` | In one operator observation, non-thinking generations completed in 12–20 s while a single thinking round ran past two minutes (a GLM round behind one Anthropic-compatible endpoint took 145 s, which the old 120 s default killed mid-round). That is a single provider/host observation used to justify the default, **not a benchmark** — raise the knob for slower endpoints, together with `OXO_FLOW_AI_MAX_TOKENS` |

The Anthropic Messages backend always sends the budget; OpenAI-compatible
requests send it only when `OXO_FLOW_AI_MAX_TOKENS` is explicitly set (and
then clamp it against `OXO_FLOW_AI_CONTEXT_TOKENS`), and the `openai-responses`
backend sends `max_output_tokens` under the same rule. Ollama uses the model's
own output budget and ignores both knobs.

Quality evidence for these calibrations (gate-scored benchmark,
before/after the generation unification) lives in `eval/frontier/` in
the repository. The architecture view of the shared harness — how the
CLI, translate, and chat surfaces differ only in provider resolution,
tool policy, and presentation — is in
[Architecture → AI Subsystem](https://traitome.github.io/oxo-flow/latest/reference/architecture/#ai-subsystem).
