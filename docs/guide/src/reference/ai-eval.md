# Evaluate the AI Features

oxo-flow's AI surfaces (tool lookup, `template --ai` workflow generation,
and `ai explain`) are evaluated with a self-contained benchmark in the
`eval/` directory of the repository; `report --ai` interpretation has its
own seeded-failure benchmark under `eval/interpretation/`. `--ai-recover`
repair is prototype-grade: the verified-repair loop (atomic patch,
`--resume-failed` rerun, checkpoint `repair_record`) and its 6/13
seeded-campaign result are documented in the Vision and ROADMAP (Stage 12.3). The
judge is oxo-flow's own fresh knowledge base plus its own validators
(`validate`, `lint`) — a closed loop an external MCQ benchmark cannot
provide.

> Terminology: **pass@1 / pass@k**, **fidelity**, and **seed** are defined
> in the [Glossary](glossary.md#benchmark-terms); diagnostic codes in
> gate verdicts are listed under
> [Diagnostic Codes](glossary.md#diagnostic-codes).

## Three layers

| Layer | What is evaluated | Example metric |
|---|---|---|
| **Tool** | Knowledge grounding: does the AI name the right tool, the right version, and refuse fake tools? | `name_match`, `version_match`, `no_hallucination` |
| **Rule** | Single-step generation: right tool, pinned version that exists in the knowledge base, key parameters, normalized I/O declarations, explicit resources | `tool_present`, `version_pinned`, `io_declared`, `resources_in_range` |
| **Workflow** | End-to-end generation: structural validity, step/tool coverage, DAG edges, final outputs across repeated trials | `validate_pass`, `lint_pass`, `step_coverage`, `edge_coverage` |

## The loop

```bash
# 1. Capture AI outputs for the approved gold rows
python3 eval/scripts/capture_tool.py --out outputs/tool_answers.csv --trials 5
python3 eval/scripts/capture_workflow.py workflow --out outputs/workflows --oxo-flow target/debug/oxo-flow --trials 5

# 2. Judge them
python3 eval/scripts/runner.py tool --captures outputs/tool_answers.csv
python3 eval/scripts/runner.py workflow --captures outputs/workflows --oxo-flow target/debug/oxo-flow
```

Results land in `eval/results.csv`; each row is one judged trial with
per-metric scores and an `overall` mean. The runner also writes
`eval/results.items.csv` (per-item aggregates with `pass@1` and `pass@k`) and
`eval/results.summary.json` (dataset summary, 95% bootstrap confidence
intervals, breakdowns, capture availability, and capture manifest).

Capture manifests record git SHA, gold/knowledge hashes, provider/model
identity, sampling settings, timestamps, and per-trial metadata so later
analysis can be audited and reproduced. Failed or missing captures are excluded
from model metrics and reported as infrastructure availability, not silently
scored as zero.

### Optional independent AI review

Add `--ai-judge` to request an advisory expert-model review after deterministic
judging:

```bash
AI_JUDGE_PROVIDER=openai \
AI_JUDGE_BASE_URL=https://example.endpoint/v1 \
AI_JUDGE_MODEL=chosen-judge-model \
AI_JUDGE_API_KEY=... \
python3 eval/scripts/runner.py workflow --captures outputs/workflows \
  --oxo-flow target/debug/oxo-flow --out eval/results-workflow.csv --ai-judge
```

Never pass the API key as a CLI argument or commit it to the repository. The
advisory reviewer returns four 0--10 dimensions—scientific correctness,
completeness, engine conformance, and usability—with rationales, confidence,
and major risks. Results are written separately as
`eval/results-workflow.ai_judge.csv` and
`eval/results-workflow.ai_judge.summary.json`; they never change the
deterministic score of record. Review/API failures are retained as errors so a
failed judge cannot fabricate a score.

Capture uses the same provider resolution order as oxo-flow itself: `OXO_FLOW_AI_PROVIDER`, generic `OXO_FLOW_AI_*` overrides, provider-specific env vars (Anthropic/OpenAI/DeepSeek/Ollama), then `~/.oxo-flow/ai_config.json`. This keeps benchmark captures aligned with the real CLI/web AI surfaces instead of assuming only one wire protocol. The advisory judge has a separate `AI_JUDGE_*` configuration so it can be an independent model and can be replaced without changing the benchmark.

## Gold set and human review

The gold answers live in `eval/gold/*.csv`. `tool.csv` is generated
deterministically from the embedded knowledge base
(`python3 eval/scripts/gen_tool_csv.py`); `workflow.csv` can be regenerated
with `python3 eval/scripts/build_workflow_gold.py` (defaulting to the in-repo
CSV path); `rule.csv` and `workflow.csv` are drafted from the gallery and the
[oxo-flow-community](https://github.com/oxo-flow-community) workflows.
Every row carries a `provenance_url` pointing at its primary source.

Rows start at `review_status = draft` and are **skipped** by capture and
runner until a reviewer accepts them (`approved` / `corrected`); if no
reviewable rows exist the harness fails fast instead of silently emitting an
empty report.

> **Benchmark integrity & verification status:** all 257 gold rows are
> cryptographically bound to an immutable audit evidence ledger
> (`eval/review/evidence.jsonl`) via SHA-256 canonical fields hashing
> (`reviewer = wangshx`, 2026-10-31, AI-assisted verification baseline under
> maintainer supervision). Automated reviewer placeholders (`*-automated`) are
> permanently barred by CI.
> Independent double-blind human review and PABAK concordance reporting
> remain standing requirements prior to manuscript submission.
> `python3 eval/scripts/verify_gold.py` audits cryptographic ledger consistency,
> and `python3 eval/scripts/check_gold.py` (`make eval-lint`) guards consistency
> rules on every push. Complete methodology and statistical design are
> documented in `eval/review/METHODOLOGY.md`.

The deterministic grounding half of the tool layer is additionally
guarded in CI by `crates/oxo-flow-ai/tests/knowledge_grounding.rs` —
no API key required, runs on every push.

## Frontier benchmark (cross-path quality/cost)

`eval/frontier/` is a complementary, self-contained benchmark that measures
the **quality/cost frontier across generation paths** rather than
gold-set coverage on a single path. The default intent set for new
campaigns is v2 (`eval/frontier/intents-v2.json`), which corrects the
independent 2026-11-28 audit's FLAWED / AMBIGUOUS / GATE-UNFAIR /
DUPLICATE findings; `eval/frontier/intents.json` remains the frozen v1
fixture used by the historical campaign. Deliberately vague intents
(`"vague": true`) are reported separately and excluded from tier
aggregates and the primary paired tests (an all-cells sensitivity is
labeled). It runs a tiered intent set (easy /
medium / hard) through three variants matching the pre-registered
matched three-arm ablation — `unconstrained` (Arm A: a single-shot naive
prompt, no tools, no knowledge injection; a bare-prompt baseline, not a
product path), `syntax-only` (Arm B: the full CLI path `template --ai`
with TOML/DAG syntax + structural feedback only), and `full-contract`
(Arm C: the same path plus a feedback loop over the engine's blocking
BioTypes, scientific-preflight, and `deep_check` contract findings, enabled
by `--ai-contract-feedback`; advisory warnings — D003/D004, advisory
TYPE-008/009/010, and operational SCI advisories — are not fed back, issue
#1445 L3c) — and judges every artifact with cumulative deterministic layers: (a) the three static gates
(`validate`, `dry-run`, `lint`; exit code only), (b) gates plus a
normalized named-tool fidelity check, and (c) gates + fidelity plus the
v2 method guard that rejects a declared wrong method (the audit-identified
`bwa` for whole-genome bisulfite sequencing). For the v2 fixture, layer (c) was the primary outcome; the v3 fixture adds
layer (d) (`gates_fidelity_method_steps_method_guard`), which is its primary
outcome. No LLM judge is used, and none of the layers certifies scientific
or execution correctness. Arm B and Arm C differ by the engine feedback
toggle, not a label.

Per-run token usage comes from the AI session archives (the
`syntax-only`/`full-contract` variants) or the provider response (the
`unconstrained` variant), so each cell of the {arm × model} matrix
reports gate pass@1 alongside tokens, estimated cost, and wall time.
This is the evidence base for the unified generation harness (see
[Architecture → AI Subsystem](architecture.md)) and for sizing its cost
tiers.

```bash
python3 eval/frontier/run_eval.py --variants unconstrained,syntax-only,full-contract
```

See `eval/frontier/README.md` for the full method, price-table
configuration, and known limitations.

### Campaign results

- v1 development set (2026-11-28): Arm A `unconstrained` 0/108, Arm B `syntax-only` 92/108, Arm C `full-contract` 49/108; the C failures were one provider outage, and the intents are not held out ([report](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md)).
- v2 development set (2026-11-29/30): A 0/99, B 72/99, C 71/99 at layer (c); B vs C exact p = 1.0 ([report](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v2-20261129-194255.md)).
- v3 held out, three providers (2026-12-01/02, 648 cells): A 0/198, B 89/198, C 74/198 at layer (d); no per-provider B-vs-C contrast was significant (Holm), the pooled secondary exact sign test (a post-data label correction of the pre-registered "provider-stratified" name; equal-weight strata) was p = 0.0315 with approximate within-task independence, and engine-arm failures were dominated by provider infrastructure, so these are not capability estimates ([report](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md), [stable-provider plan](https://github.com/Traitome/oxo-flow/blob/main/eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md)).

### Cumulative judge layers: measured redundancy and the kept guards

The v3 report's cumulative decomposition over the pooled specified cells
(198 per arm) shows how much discriminating work each layer actually did
([report §3.5](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md)):

| Arm | (a) gates | (b) +fidelity | (c) +method guard | (d) +method steps (primary) |
| :--- | :---: | :---: | :---: | :---: |
| A | 0 | 0 | 0 | 0 |
| B | 99 (50.0%) | 99 (50.0%) | 98 (49.5%) | 89 (45.0%) |
| C | 86 (43.4%) | 86 (43.4%) | 86 (43.4%) | 74 (37.4%) |

The measured redundancy, stated plainly:

- **Layer (b) equals layer (a) for every arm.** Every gate-passing
  engine-arm artifact already named all required tools; the fidelity layer
  blocked zero cells in v3.
- **The method guard (c) blocked exactly 1 B cell and 0 C cells** relative
  to (b); the method-steps layer (d) blocked 9 B and 12 C cells relative
  to (c).
- **Layer (d) is a keyword text proxy.** A comment or an `echo` that names
  a step's keyword satisfies it — the `shell_only_skeleton` negative
  control passes every layer precisely to document this residual blind
  spot. No layer certifies scientific or execution correctness.

**Decision: layers (b) and (c) are kept.** They cost effectively nothing
(deterministic text checks after the gates already ran), and two campaigns
are not enough evidence to delete cheap guards. Any decision to merge or
remove them must come from new data — specifically the pre-registered
execution-verified secondary outcome below, whose executed dataset would
give the text layers a ground truth to be validated against.

**The historical counterexample is fixed and must not be cited as
current.** The gate-passing `wgbs-bismark` artifact from the 2026-11-28
audit (BWA-mem aligned reads fed to a bisulfite methylation extractor) was
a finding against the **v1** intent set, which declared no `forbids`. The
v2 intent was rewritten with `forbids: ["bwa"]` and a richer `requires`
list, and the v3 held-out set contains no WGBS intent at all. The v2/v3
judges reject the invalid shape (pinned by the
[negative-control corpus](https://github.com/Traitome/oxo-flow/blob/main/eval/frontier/negative_controls/)),
so citing it as a live counterexample misstates the current judge.

**What does pin the guaranteed outcome: the curated contract controls.**
The layers above judge generated artifacts; the outcome the product
actually guarantees is narrower and fully deterministic — a workflow
parses, passes `validate` (structure plus the blocking BioType check), and
clears plan-time admission (undefined `{config.<key>}` references and
engine-reserved placeholders). `eval/frontier/contract_controls/` holds a
known-good fixture plus one known-bad fixture per concrete failure class
(syntax `PARSE`, types `TYPE-001`, plan admission `E005`), with committed
verdicts recorded from a real engine binary;
`test_contract_controls.py` re-runs both surfaces when a binary is
available and fails on separation or drift, with no provider call.

**Execution-verified secondary outcome: pre-registered, not yet
executed.** The planned next layer runs a small fixture subset (tiny
synthetic inputs, digest-pinned tool containers) and scores whether the
generated workflow actually executes and its declared outputs materialize
with the expected content class. Its design, cost bound, pass/fail
criteria, and ITT treatment are frozen in
[`eval/frontier/EXECUTION_LAYER_PREREGISTRATION.md`](https://github.com/Traitome/oxo-flow/blob/main/eval/frontier/EXECUTION_LAYER_PREREGISTRATION.md);
it will be executed with the next campaign (never per-PR), and the frozen
v1/v2/v3 evidence is not rewritten by it.
