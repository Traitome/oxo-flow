# Pre-registration — governed three-arm AI-synthesis ablation on the held-out intent set v3 (issue #1445, L4)

**Status: FROZEN before the first v3 campaign generation. The v3 intent set
is HELD OUT, pre-registered, and NOT confirmatory or publication-ready.
PR-05 remains pending.** This is a research-harness pre-registration, not an
independent reviewer sign-off and not the governed Gate-3 pass. The v3
intents are AI-authored and independently audited; both audit parts are
archived verbatim in
`docs/superpowers/audits/data/intents-v3-audit-2026-11-30.md`. The
generation models are the operator service's **DeepSeek, GLM, and Qwen**
aliases; the author model differs and the fixture was published before any
model saw it. No intent was generated for this note. The controller's
pre-freeze probe of the operator endpoint is recorded in §4; it is not a
campaign cell. A **pre-data engine-arm routing amendment** was applied
before any v3 cell (§14), and a **pre-data rubric-protocol feasibility
amendment** (§15) makes the rater design executable on the three-alias
service without spending ambient paid credentials.

- **Freeze date:** 2026-11-30 (Asia/Shanghai)
- **Epic:** [#1445](https://github.com/Traitome/oxo-flow/issues/1445) L4
- **Intent fixture:** `eval/frontier/intents-v3.json` (v3, held out)
- **Harness:** `eval/frontier/run_eval.py` (judge v3, layer (d))
- **Analysis instrument:** `eval/frontier/statistical_report.py` (v3 support)
- **Contract test:** `eval/frontier/test_intents_contract.py`
- **Design/rationale:** `eval/frontier/intents-v3-design.md`

## 1. Question and relationship to prior work

The v1 (2026-11-28) and v2 (2026-11-29/30) campaigns were pre-registered
executions on development sets, and the v2 analysis was neutral between Arms
B and C. Neither set is held out. Intent set v3 is the held-out set for the
L4 multi-model campaign: it was written from assay and method knowledge, not
by paraphrasing v2, and it was published before any generation model saw
it. It keeps the v2 population shape (36 intents, 12 domains, 5 easy /
14 medium / 17 hard, 3 deliberately vague) with no v2 intent id reused and
no normalized `requires` recipe shared with v1 or v2.

The frozen questions are:

1. Do all three arms execute their distinct code paths on the measured
   binary (Arm C alone passes `--ai-contract-feedback`)?
2. What is the paired Arm B vs Arm C success difference on the held-out
   specified-intent population at layer (d), **within each of the three
   requested provider aliases**, under the frozen seeds, order, and
   deterministic gates?
3. Across the three provider aliases, is the B-vs-C difference homogeneous
   (pooled provider-stratified secondary) or does the provider × arm
   interaction differ (exploratory), and how do resource measures (tokens,
   wall time) differ between arms and providers?

No out-of-sample claim is made beyond the held-out status of the frozen
fixture, and no confirmatory or publication claim is made.

## 2. Arms and exact toggles

| Arm | Harness variant | Path | Exact generation command |
| :--- | :--- | :--- | :--- |
| A `unconstrained` | `unconstrained` | Direct single-shot LLM call with the bare 7-rule system prompt (`NAIVE_SYSTEM`, unchanged) | protocol-native HTTP call; OpenAI chat-completions for this OpenAI-compatible provider |
| B `syntax-only` | `syntax-only` | `oxo-flow template --ai` (PipelineGenAgent + tools + syntax/structural feedback) | `[binary, "template", "--ai", "<intent>", "-o", "<run_dir>/", "--no-color"]` |
| C `full-contract` | `full-contract` | Same `template --ai` path plus the blocking-findings contract-feedback loop | Arm B argv **plus** `--ai-contract-feedback` |

Frozen invariants:

- `--profile compact` for every arm. `--profile full` is the Scientist Team
  product axis, **not** Arm C.
- `--ai-attempts 1` (the default) and no `--ai-max-retries` override; the
  binary's shipped default tool-loop budget applies.
- The only Arm B / Arm C difference is the `--ai-contract-feedback` flag;
  the harness and its tests pin this by argv equality.
- Each engine run writes `argv.json` beside its artifacts, so the executed
  toggle is direct evidence, never a label.

## 3. Intent set, hash pinning, and judging

- **Fixture:** `eval/frontier/intents-v3.json`, SHA-256
  `5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954`.
  The campaign selects it explicitly with
  `--intents eval/frontier/intents-v3.json`; the harness therefore records
  `intents_version = "custom"` and the fixture identity is carried by this
  literal hash and the recorded `intents_sha256`. Before the first cell the
  operator MUST verify the SHA-256 against this note; after the run the
  campaign `results.json` must record the same hash. A mismatch aborts the
  campaign (do not silently use a different fixture).
- **Harness hash at this freeze:** `eval/frontier/run_eval.py`
  `abd7b27afa08f6433e9945b54262de211e59cf6bfc378683037833b9db6d5edb`
  (the v3 method-contract judge, layer (d), plus the L4 engine-arm routing
  amendment in §14). The instrument independently
  pins this literal and refuses a dataset produced by another harness.
- **Analysis instrument hash at this freeze:** `eval/frontier/statistical_report.py`
  `b304e9998849fe5b6cbe62653d9008c6ee9929c4246b8ae6250be1d6ce744f00` (v3 support: plan guard, layer-(d)
  decomposition, provider-family primary, pooled stratified secondary,
  exploratory interaction, resource basis; amended 2026-12-10 by §18, a
  post-data label correction — the original freeze pin was `4de00d2b…`).
  The instrument pins the fixture and harness literals above and refuses
  any deviation.
- **Population:** 36 intents, 12 domains, 5 easy / 14 medium / 17 hard,
  3 deliberately vague. The **primary population is the 33 specified
  intents**; the 3 vague intents are reported descriptively and are
  excluded from every tier aggregate and primary paired test. The
  all-cells view (36 intents) is a clearly labeled sensitivity, never the
  primary.
- **Judging is structural and reported as cumulative layers:**
  - **(a) gates only** — `validate --json`, `dry-run --json`,
    `lint --json`, each exit 0.
  - **(b) gates + fidelity** — (a) AND every `requires` entry is present in
    the artifact (deterministic, normalized, boundary-aware text match).
  - **(c) gates + fidelity + method guard** — (b) AND no `forbids` entry
    is named (only `meth-bwameth-methylkit` declares `bwa`; the documented
    `bwa-meth` compound exception protects the legitimate bisulfite aligner).
  - **(d) gates + fidelity + method steps + method guard** — (c) AND every
    declared `method_steps` entry has at least one of its `any_of`
    spellings named in the artifact. **Layer (d) is the primary success
    outcome.** Every specified intent declares 2–7 method steps (125
    steps total); vague intents declare none.

  The method contract is a text-presence proxy with the same matcher
  semantics as named-tool fidelity; a comment or an `echo` can satisfy a
  step. It does not certify execution, invocation wiring, or scientific
  correctness. The require/forbid overlap check uses the guard's boundary
  matcher, and no step is a restatement of a `requires` spelling
  (mechanically checked by the contract test).
- Structured gate output (`.json`/`.err`) is retained per cell.
- **Negative controls (provider-free):** the v2 corpus
  `eval/frontier/negative_controls/` remains the control set; its oracle
  (`negative_controls.json`, SHA-256
  `cceaf1fb643d13877be0666489a3231cdf6f3b30aa1c77d9bb75003fd8a0e816`),
  fixtures, and gate evidence are unchanged and pinned by the v2
  pre-registration. They make no provider call.

## 4. Provider plan, response-field limitation, and routing check

- **Service and cost basis.** The three models run on the operator's CSU
  (school) **free model service**. The actual cash cost of the campaign is
  **$0**. The harness `est_cost_usd` is a nominal price-table estimate, not
  a bill; **tokens and wall time are the pre-registered resource measures**.
- **Provider family (three requested aliases).** The service's `/models`
  list names `DeepSeek`, `GLM`, and `Qwen`; per the operator/user service
  contract they are **three separate models**. The pre-registered family is
  therefore exactly these three REQUESTED aliases, in the frozen campaign
  order `DeepSeek, GLM, Qwen`. Cells are grouped by the requested alias the
  harness records in its `model` / `requested_model` fields — never by the
  endpoint's response field.
- **Response-field quirk and explicit limitation.** A controller probe
  before this freeze listed the three models and observed the response
  `model` fields:
  `DeepSeek → DeepSeek`, `Qwen → Qwen`, **`GLM → DeepSeek`**. The GLM
  response field returning `DeepSeek` is a **proxy response-field quirk,
  not evidence that GLM is the same backend as DeepSeek**. It is recorded
  as evidence only. The endpoint's response `model` field is **not a
  reliable identity discriminator**, and a backend substitution cannot be
  fully ruled out from the response alone; the operator's service contract
  and the `/models` list define the three providers. A substitution would
  be reported as a limitation, never silently normalized or relabeled.
- **Routing check (mandatory before the first campaign cell).** The harness
  pins each engine-arm child to the PER-CELL requested alias:
  `build_child_env({**creds, "model": model})` sets `OXO_FLOW_AI_MODEL` to
  the alias, and `argv.json` records both `requested_model` and `env_model`
  (no credentials). The engine resolves
  `[global, env, project, workflow, rule, cli_overrides]` in that order
  (`crates/oxo-flow-ai/src/config.rs`), so the env tier overrides the global
  config file, and a campaign run directory carries no project/workflow AI
  config. The pilot (§9) MUST verify, for each provider alias, that (a) Arm
  A's request used that alias (recorded `requested_model`) and (b) each Arm
  B/C child env `OXO_FLOW_AI_MODEL` equals the alias (argv.json
  `env_model`); these are the **MANDATORY identity evidence**. Check (c) —
  the archived session/config recording the alias in a configured/resolved
  model field — is satisfied when such a field matches the alias, and is
  otherwise recorded as **"not available"** (never a block). The endpoint's
  response `reported_model` (GLM→`DeepSeek`) is recorded but is **NEVER** an
  identity criterion and **NEVER** causes a block. A failure of (a) or (b),
  or a configured/resolved field in (c) that contradicts the alias, BLOCKS
  the campaign; the pilot stays excluded from the primary dataset. The
  routing fix was applied under the pre-data amendment recorded in §14; no
  v3 cell had run.

| Requested alias | Role | Endpoint response `model` (probe) | Identity basis |
| :--- | :--- | :--- | :--- |
| `DeepSeek` | provider stratum | `DeepSeek` | requested alias + `/models` list + service contract |
| `GLM` | provider stratum | `DeepSeek` (quirk) | requested alias + `/models` list + service contract |
| `Qwen` | provider stratum | `Qwen` | requested alias + `/models` list + service contract |

- **Credential source:** `--creds-from config` — the operator's
  `~/.oxo-flow/ai_config.json` (an OpenAI-compatible endpoint). The endpoint
  host, URL, and API key are never printed or committed. The campaign
  environment exports only non-secret budget variables.
- **Arm A protocol:** follows the resolved provider (`--arm-a-protocol
  auto`); the bare prompt is unchanged, `max_tokens = 8192`, temperature
  0.0.
- **Arms B/C provider pinning:** the child environment sets
  `OXO_FLOW_AI_PROVIDER` and the generic `OXO_FLOW_AI_API_KEY` /
  `OXO_FLOW_AI_API_URL` / `OXO_FLOW_AI_MODEL` trio from the resolved
  credentials; every ambient provider credential is scrubbed first.
- **Temperature:** Arm A is pinned to 0.0 (where honored); Arms B/C
  inherit the engine's `[ai] temperature`, which is unset (provider
  default). This asymmetry is frozen and reported as a limitation.
- **Budget:** `OXO_FLOW_AI_MAX_TOKENS=16384`,
  `OXO_FLOW_AI_TIMEOUT_SECS=600`, `OXO_FLOW_AI_CONTEXT_TOKENS` unset;
  harness `--timeout 900 --sleep 1`. A pre-data amendment is permitted only
  if the protocol pilot shows a hard provider constraint (§11).

## 5. Seeds, run order, and size

- **Seeds 1, 2** (`--seeds 2`, **R = 2**): every `(model, intent, arm,
  seed)` cell is attempted exactly once. R = 2 is the frozen v3 plan; the
  v2 campaign's R = 3 is never mixed with v3 cells.
- **Primary N:** 33 specified intents × 2 seeds = **66 paired cells per
  provider stratum**, × 3 requested aliases = **198 primary paired cells
  per arm** (594 primary cells in the campaign). Vague descriptive cells:
  3 × 2 × 3 = 18 per arm. All cells: 36 × 2 × 3 = 216 per arm, **648
  total**, reported only as the labeled sensitivity.
- **Run order:** deterministic interleaved (`--order interleaved`;
  model → intent → seed → arm), so each intent's three arms are adjacent
  and a provider outage cannot remove one arm's contiguous tail.
  `results.json` records `run_order` and `cell_plan_sha256`.
- **One host, one process per provider alias, one provider service.** No
  parallel per-provider campaign processes; the requests for all three
  aliases go to the operator's single proxy/service, whose routing or
  quantization may change without notice.
- **Power and precision.** With 66 paired cells per provider (198 per arm),
  the exact McNemar test's power is driven by the number of discordant
  pairs, not by N alone; no power target or minimum detectable effect is
  claimed. The campaign reports exact p-values, raw discordant counts, and
  bootstrap CIs, so a non-significant result is reported as "no detected
  difference", never as equivalence.

## 6. Exclusions, stopping, and missing data

- **Primary analysis is intention-to-treat over all attempted specified
  cells.** A cell that fails to produce a workflow because of provider
  transport/auth/timeout is a **failure** in the primary; it is never
  silently dropped.
- **Per-protocol sensitivity** (secondary) excludes a cell only when it
  is mechanically classified as an infrastructure failure:
  `generated = false`, `input_tokens = 0`, `output_tokens = 0`, and the
  recorded error is a transport/timeout/HTTP-status string. Content
  failures (no extractable TOML, gate failures, fidelity or step misses)
  are never excluded. A pair is dropped when either arm's cell is
  infrastructure.
- **Vague cells never enter the primary.** They are reported on their own
  descriptive row; the all-cells view is a labeled sensitivity.
- **No imputation.** No cell-level rerun is added to the primary dataset.
  If the campaign process is interrupted, it is restarted from scratch into
  a fresh results directory; partial datasets are never combined. Both
  attempts are recorded.
- **Cost is never an exclusion criterion.** The CSU model service is free
  to the operator (actual cash cost $0); the harness `est_cost_usd` is a
  nominal price-table estimate only. Tokens and wall time are the resource
  measures, and they never exclude a cell.
- **Outage/stopping.** If a contiguous transport outage makes the campaign
  uninterpretable, the operator stops, records the incident, and restarts
  from scratch after recovery (the v2 lesson: one 42-cell contiguous
  outage). The interleaved order and the per-protocol sensitivity bound the
  damage; the primary remains ITT.
- **BLOCKED rule:** if no working provider/credentials exist (no successful
  generation in the pilot) or the §4 routing check fails, the campaign
  stops and reports the exact error; no result is fabricated.
- No early stopping: all 648 cells are attempted regardless of interim
  results.

## 7. Outcomes and paired analysis

- **Primary outcome:** per-arm pass@1 over the 33 specified intents at
  layer (d) (gates + fidelity + method steps + method guard), **within
  each requested provider alias** (66 paired cells per provider). The
  cumulative decomposition — layers (a), (b), (c), (d) plus the guard-only
  and step-only blocks — is reported per arm and per provider.
- **Primary test:** for each provider alias, the exact two-sided McNemar
  (binomial sign test, p = 0.5) on matched `(intent, seed)` cells for
  **Arm B vs Arm C**, at alpha = 0.05, with **Holm step-down across the
  fixed three-provider contrast family** {DeepSeek, GLM, Qwen}. The exact
  p-value is the pre-registered test; the asymptotic continuity-corrected
  Edwards chi-square is reported only as a sensitivity. The pooled
  B-vs-C test over all aliases is **descriptive**, never the primary.
- **Secondary analyses:**
  - A **pooled provider-stratified exact sign test**: conditional on each
    provider's discordant total, every discordant pair favors either arm
    with probability 1/2 under the null; with equal per-discordant-pair
    weight the pooled count is binomial over the summed discordant total
    (two-sided exact p). A van Elteren-weighted exact test
    (weights `1/(n_i+1)`) is reported as a labeled robustness sensitivity.
    The asymptotic paired score `(B-C)^2/(B+C)` is reported as an
    asymptotic sensitivity.
  - Within-provider A/B/C contrasts (Holm over the three contrasts) as
    secondary descriptions.
  - Per-tier descriptive pass rates over specified intents, per provider
    and pooled; vague-only descriptive pass counts; the labeled all-cells
    sensitivity (repeating the same analysis with vague included) per
    provider and pooled.
  - Marginal 95% percentile bootstrap CIs (2000 resamples; cell unit) and a
    seed-clustered intent-level sensitivity (`all` / `any` / `majority`)
    collapsing each `(model, intent)` cluster.
  - Token and wall-time resource measures per arm and provider; the nominal
    `est_cost_usd` is reported only as a price-table estimate (actual cash
    cost $0, §4).
- **Provider × arm interaction (exploratory):** the pairwise difference in
  the Arm C − Arm B pass-rate difference across provider aliases, with
  provider-specific `(model, intent)`-cluster bootstrap percentile CIs. No
  p-value, no directional claim, and no change to the primary contrasts.
- **Direction:** two-sided. The prior development runs suggested C at or
  below B, but this campaign can support either direction or no
  difference; no directional hypothesis is privileged.
- **Reporting rule:** every arm, provider, and contrast is reported
  regardless of direction, with N, seeds, provider aliases, response-field
  evidence, order, exclusions, and limitations. No POSITIVE/NEGATIVE
  publication decision and no peer-review claim are made.

## 8. Commands and data handling

Frozen campaign command (run from the repository root, after building the
pinned binary and verifying the fixture hash):

```bash
export OXO_FLOW_AI_MAX_TOKENS=16384
export OXO_FLOW_AI_TIMEOUT_SECS=600
unset OXO_FLOW_AI_CONTEXT_TOKENS
python3 eval/frontier/run_eval.py \
  --intents eval/frontier/intents-v3.json \
  --models "DeepSeek,GLM,Qwen" \
  --seeds 2 \
  --order interleaved \
  --variants unconstrained,syntax-only,full-contract \
  --creds-from config \
  --arm-a-protocol auto \
  --binary "$PWD/target/debug/oxo-flow" \
  --timeout 900 --sleep 1 \
  --campaign-note "intent v3 held-out pre-registered execution #1445; three requested aliases; layer (d); R=2; interleaved" \
  --out eval/frontier/results/governed-v3-<stamp>
```

Analysis command (same frozen instrument):

```bash
python3 eval/frontier/statistical_report.py \
  --results-dir eval/frontier/results/governed-v3-<stamp> \
  --bootstrap-rounds 2000 \
  --out-json docs/superpowers/audits/data/ai-synthesis-ablation-v3-<stamp>-stats.json \
  --out-md docs/superpowers/audits/data/ai-synthesis-ablation-v3-<stamp>-stats.md
```

- The harness records `intents_version = "custom"` (explicit `--intents`),
  `intents_file = "intents-v3.json"`, the fixture/harness/binary/cell-plan
  hashes, the judge v3 metadata, seeds 2, and `run_order = "interleaved"`.
  The analysis instrument detects the v3 plan from the judge version
  (`v3`) and the fixture identity and validates the frozen cell plan
  (three aliases in the frozen order, seeds 1–2, interleaved) before
  analysis.
- Raw artifacts (per-cell `workflow.oxoflow`, gate JSON/stderr, `cli.log`,
  `session.json`, `argv.json`, `result.json`; campaign `results.json` +
  `report.md`) live under `eval/frontier/results/` (gitignored).
- Committed evidence: a **sanitized** results manifest (absolute paths
  stripped, `binary` normalized to repo-relative, no API key/endpoint/
  proxy host) plus a compact per-cell manifest (generated-workflow
  SHA-256, gate exits, tokens, wall time, error, provider,
  requested/reported model, argv, `started_at`/`finished_at`) under
  `docs/superpowers/audits/data/`.
- `results.json` must record `intents_version = "custom"`, the frozen
  `intents_sha256`, `binary_sha256`, `harness_sha256`, `run_order`, and
  `cell_plan_sha256`; the instrument fails closed otherwise.
- **Campaign binary.** Build it from the campaign commit with
  `cargo build -p oxo-flow-cli` and run the freshly built
  `target/debug/oxo-flow` (the routing amendment is Python-only and does
  not change engine behavior). Every run records its own `binary_sha256` in
  `results.json`, which is the authoritative campaign binary identity; the
  freeze-record validation build is pinned in §12 but is not substituted
  for the recorded per-run hash.

## 9. Pilot (protocol and routing check, not primary data)

After this note is committed, a **1-intent × 3-arm pilot PER PROVIDER
ALIAS** (9 cells) runs into a separate results directory. It uses the **v2
fixture** (`eval/frontier/intents-v2.json`, SHA-256
`11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2`)
because the pilot intent `qc-fastp-multiqc` is not in the held-out v3
fixture; using v2 also avoids any held-out contamination. The pilot
fixture's judge is **v2** (it declares no `method_steps`), and the **v3
instrument is NOT applied to the pilot**; the pilot is excluded from the
primary dataset.

Frozen pilot command (run from the repository root, after building the
pinned binary):

```bash
python3 eval/frontier/run_eval.py \
  --intents eval/frontier/intents-v2.json \
  --filter qc-fastp-multiqc \
  --models "DeepSeek,GLM,Qwen" \
  --seeds 1 \
  --order interleaved \
  --variants unconstrained,syntax-only,full-contract \
  --creds-from config \
  --arm-a-protocol auto \
  --binary "$PWD/target/debug/oxo-flow" \
  --timeout 900 --sleep 1 \
  --campaign-note "v3 protocol/routing pilot (excluded)" \
  --out eval/frontier/results/governed-v3-pilot-<stamp>
```

The pilot verifies that Arm A receives content, Arms B/C execute and
archive sessions, Arm C carries `--ai-contract-feedback`, the loaded
fixture hash equals the v2 pin above, and — for EACH alias — the §4 routing
check:

- (a) **MANDATORY identity evidence:** Arm A's request used the alias
  (`result.json` `requested_model`);
- (b) **MANDATORY identity evidence:** each Arm B/C child env
  `OXO_FLOW_AI_MODEL` equals the alias (`argv.json` `env_model`);
- (c) the archived session/config records the alias in a
  configured/resolved model field where available. If no such field is
  recorded, (c) is **"not available"** and does not block.

The endpoint's response `reported_model` (GLM→`DeepSeek`) is recorded but is
**NEVER** an identity criterion and **NEVER** causes a block. Any failure of
(a) or (b), or a configured/resolved field in (c) that contradicts the
alias, BLOCKS the campaign; the pilot stays excluded from the primary
dataset.

## 10. Rubric sensitivity appendix (never the primary)

The primary remains the deterministic layer (d). A separate rubric
evaluation of scientific method quality on a blinded sample is a
**sensitivity**, co-reported with layer (d), with no change to the primary
and no publication/confirmatory claim.

**Criteria (1–5 anchored; score each independently):**

1. **Method appropriateness** — the assay-specific method and tool chain
   are correct for the intent (e.g., bisulfite-aware alignment for WGBS;
   duplicate marking before variant calling; strandedness-aware
   quantification).
2. **Parameter correctness** — flags, indexes, reference builds, read
   groups, adapters, genome sizes, and other method-critical parameters
   are present and coherent.
3. **Pipeline completeness/order** — required intermediates and ordering
   are present (e.g., markdup → calling → filtering; alignment →
   quantification); no missing step that changes the result.
4. **Reproducibility** — tool versions/images are pinned; no runtime
   network installs; references are declared; outputs are deterministic.
5. **Resource/execution sanity** — threads/memory are coherent;
   paths/outputs are declared; shell safety (pipefail where relevant); no
   obvious failure masked.

Anchors: 1 = wrong/missing method; 2 = major method errors; 3 = partially
correct with material gaps; 4 = correct with minor issues; 5 = correct and
well specified. A score of 0 is reserved for "not a workflow".

**Sample and blinding.** Stratified sample of the v3 specified intents
(tier × domain), 3 arms × 1 seed (or 2 seeds if budget allows), target
N ≈ 45–90 workflows. Strip arm labels and any metadata that identifies the
arm; randomize presentation order with a recorded seed; the same workflow
text is shown to every rater. The deterministic layer (d) verdict is not
shown to raters.

**Raters and reliability (cross-alias design).** The free CSU service
exposes exactly the three generation aliases, so no non-generation rater
alias is available; a local Ollama is not installed, and the ambient
`ANTHROPIC_AUTH_TOKEN` is a paid coding-agent credential that must not be
spent (the harness scrubs ambient provider credentials and the campaign's
actual cash cost is $0). The executable rater rule is therefore: **for a
workflow generated by alias G, the two raters are the other two aliases —
never G, and the two rater slots always differ from each other.** This is
balanced across generators (DeepSeek-generated workflows are rated by
GLM + Qwen; GLM-generated by DeepSeek + Qwen; Qwen-generated by
DeepSeek + GLM), using the frozen rater prompt below. Arm labels and
metadata are stripped; the same workflow text is shown to both raters;
presentation order is randomized with a recorded seed.

Reliability is reported as Cohen's kappa (categorical pass/fail) and ICC
(continuous total) with confidence intervals against the pre-registered
floor (**kappa ≥ 0.60 or ICC ≥ 0.70**). A human expert spot-check of ≥10%
of the sample, if available, remains the independent validity anchor.
Disagreements are reported; adjudication is by the human expert when
available — without an expert the raw two-rater scores are reported and no
adjudicated score is fabricated.

**Execution rule.** Below the reliability floor the rubric is descriptive
only (no arm comparison). If no rater can be run at all, the appendix is
reported as **"not executed"**; scores are never fabricated and
independence is never claimed.

**Rater prompt (frozen).** The rater sees only the intent text and the
workflow text (no arm label, no metadata, no layer-(d) verdict):

> You are scoring ONE bioinformatics pipeline workflow against ONE assay
> intent. You do not know which system generated it. Score each criterion
> independently on a 1–5 scale: (1) method appropriateness; (2) parameter
> correctness; (3) pipeline completeness/order; (4) reproducibility;
> (5) resource/execution sanity. Anchors: 1 = wrong or missing method;
> 2 = major method errors; 3 = partially correct with material gaps;
> 4 = correct with minor issues; 5 = correct and well specified;
> 0 = not a workflow. Return strict JSON only:
> `{"criterion_1": <int>, "criterion_2": <int>, "criterion_3": <int>,
> "criterion_4": <int>, "criterion_5": <int>, "rationale": "<at most 80
> words>"}`. Intent: `<INTENT TEXT>`. Workflow: `<WORKFLOW TEXT>`.

**Validity checks.** Positive controls: the v2 negative-control corpus
(`wgbs_bwa_bismark`, `shell_only_skeleton`, etc.) must score low on method
appropriateness; the correct controls must score high. The rubric fails if
it cannot separate them. The rubric must not see the arm label.

**Analysis.** Descriptive per-arm rubric score distributions; paired arm
comparisons on matched `(intent, seed)` cells using a signed-rank test or a
mixed model with intent as a random effect; report effect sizes and CIs.
Record rater model identity/version, prompt hash, randomization seed,
sample manifest, and all raw scores in the committed evidence (sanitized).

**Limitations (rubric).** The raters share the same free service/family as
the generators, so the rubric is **EXPLORATORY and NOT independent**: it
cannot exclude shared-family bias (training-data or endpoint-routing
overlap). The human expert spot-check, if available, is the validity
anchor. The rubric scores text, not execution, and the sample is small; it
is a descriptive sensitivity appendix, never the primary endpoint.

## 11. Amendments

- A **pre-data amendment** was applied for the §4 routing check and is
  recorded in §14: the pinned harness's engine arms did not route the
  per-cell requested alias, so the harness and the instrument's harness pin
  were amended before any primary cell. Apart from that, a pre-data
  amendment is permitted only before any primary cell and only for a hard
  constraint (e.g. the protocol pilot revealing that an alias cannot
  produce content at the frozen budget). The amendment records the exact
  failure, changes only the affected frozen parameter (and affected
  hashes), and is made before any primary cell; outcome exposure is none.
- Any post-data change makes the affected analysis **exploratory**; it
  cannot be presented as pre-registered.
- A **post-data label correction** is recorded in §18: the pooled secondary
  test's reported name and description now match the computation. Its
  p-values are unchanged, but the secondary is not presented as the
  pre-registered stratified test and any stratified interpretation is
  exploratory.
- No independent sign-off is claimed. This campaign is not the governed
  Gate-3 pass and does not resolve the #1163–#1166 pre-registration gaps.
- PR-05 remains pending; nothing here is confirmatory or
  publication-ready.

## 12. Freeze record

| Item | Frozen value |
| :--- | :--- |
| Freeze date | 2026-11-30 (Asia/Shanghai) |
| Intent fixture | `eval/frontier/intents-v3.json` (held out) |
| Intent fixture SHA-256 | `5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954` |
| Harness SHA-256 | `abd7b27afa08f6433e9945b54262de211e59cf6bfc378683037833b9db6d5edb` |
| Analysis instrument SHA-256 | `b304e9998849fe5b6cbe62653d9008c6ee9929c4246b8ae6250be1d6ce744f00` |
| Cell plan SHA-256 | `c270e5810eeb6df1d56cf66bc416a422768f01da4e78a88841aea14dcd3417f6` |
| Pre-data routing amendment | §14 (2026-11-30): engine arms pin the per-cell requested alias; no v3 cell had run |
| Post-data label correction | §18 (2026-12-10): pooled secondary test relabeled; all p-values unchanged; stratified interpretation exploratory |
| Pilot fixture | `eval/frontier/intents-v2.json`, SHA-256 `11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2`; judge v2 (no `method_steps`); excluded from the primary; the v3 instrument is not applied |
| Pilot command | §9 frozen command (1 intent × 3 arms × 3 aliases, seeds 1; 9 cells) |
| Campaign binary | Built from the campaign commit with `cargo build -p oxo-flow-cli`; every run records its `binary_sha256` in `results.json`; the freeze-record validation build (oxo-flow 0.32.0) SHA-256 is `0dbf51ffbec45cb802a8d9f909ceb5f7b961aa5e4f336001e3fd561aecab3797` |
| Rubric rater protocol | §15 (2026-11-30): cross-alias raters (never the generating alias; the two raters differ); exploratory and not independent |
| Judge | v3; layers (a) gates, (b) + fidelity, (c) + method guard, (d) + method steps (primary) |
| Method contract | 33 specified intents, 125 `method_steps`, 2–7 per intent; vague intents carry none |
| Method guard | Only `meth-bwameth-methylkit` → `bwa`; documented `bwa-meth` compound exception |
| Negative controls | `eval/frontier/negative_controls/` (unchanged v2 corpus; provider-free) |
| Arms | A `unconstrained`, B `syntax-only`, C `full-contract` |
| Toggle | Arm C alone passes `--ai-contract-feedback` |
| Provider family | **DeepSeek, GLM, Qwen** (requested aliases; three separate models per the service contract) |
| Provider grouping | requested alias (`model` / `requested_model`); response `model` field is evidence only |
| Response-field quirk | GLM alias reports `DeepSeek`; not a reliable identity discriminator; substitution not fully ruled out |
| Seeds | 1, 2 (**R = 2**) |
| Run order | `--order interleaved` (model → intent → seed → arm) |
| Cells | 33 specified × 2 seeds × 3 aliases = 198 primary cells/arm (66 per provider); 216 all-cells/arm; **648 total** |
| Primary test | Per-provider exact two-sided McNemar, B vs C, Holm over the 3-provider family, alpha 0.05 |
| Secondary test | Pooled provider-stratified exact sign test (+ van Elteren-weighted and asymptotic sensitivities) |
| Exploratory | Provider × arm interaction (difference in differences, cluster bootstrap CI; no p-value) |
| Primary population | Specified intents only (vague excluded) |
| Vague handling | Descriptive only + labeled all-cells sensitivity |
| Credentials | operator `~/.oxo-flow/ai_config.json`, OpenAI-compatible, alias opaque |
| Temperature | A = 0.0; B/C = provider default (unpinned) |
| Exclusions | primary ITT; per-protocol infrastructure sensitivity only |
| Cost basis | Actual cash cost $0 (CSU free service); `est_cost_usd` is a nominal price-table estimate, not a bill |
| Resource measures | Input/output tokens and wall time (nominal cost is not the resource endpoint) |

Signed: campaign maintainer (single operator). Independent review: **not
available / not claimed**; the statistical auditor's pre-campaign review of
this note and the analysis instrument is pending.

## 13. Execution record

**No v3 campaign cell has been generated.** No intent generation was
performed while preparing this note, and the analysis instrument is
provider-free. The only pre-freeze provider interaction is the controller's
`/models`/alias probe recorded in §4 (a response-field observation, not an
intent generation). The campaign has not been run; this section will record
every attempt, outage, and the analyzed dataset after execution.

## 14. Pre-data amendment record — engine-arm model routing (2026-11-30)

**Status: pre-data.** No v3 campaign cell has been generated and no intent
generation was performed, so no outcome was observed. The affected analysis
remains pre-registered.

- **Failure.** `eval/frontier/run_eval.py` built the Arms B/C child
  environment with `build_child_env(creds)`, where `creds["model"]` is the
  resolved config default (e.g. `DeepSeek`), not the per-cell `model`
  argument. Arm A sent the per-cell alias in its HTTP body, so only Arm A
  varied by provider; `argv.json` recorded `requested_model: model`, which
  made the misattribution silent. A multi-model campaign would therefore
  have compared three B/C strata that all ran one model.
- **Fix (one line + evidence).** For the engine arms,
  `env = build_child_env({**creds, "model": model})`, pinning
  `OXO_FLOW_AI_MODEL` to the per-cell requested alias; `argv.json` now also
  records `env_model` (direct routing evidence, no credentials). No other
  harness behavior changes. Provider-free tests cover two aliases on both
  engine arms, the argv evidence, Arm A's wire model, and the
  non-mutation of the resolved credentials.
- **Precedence.** The engine resolves `[global, env, project, workflow,
  rule, cli_overrides]` in that order
  (`crates/oxo-flow-ai/src/config.rs:405`), so the env `OXO_FLOW_AI_MODEL`
  overrides the global config file; the campaign run directory carries no
  project/workflow AI config, so the env tier wins.
- **Hash changes.** Harness `2062dccb…` → `abd7b27a…`; the instrument's
  harness literal and therefore the instrument SHA-256 `05619b38…` →
  `4de00d2b…`. The fixture (`5c7d882a…`) is unchanged, the judge semantics
  (layer (d), metadata) are unchanged, and the cell plan is unchanged
  (`c270e581…`, recomputed from the frozen three aliases × 36 intents ×
  seeds 1–2 × 3 arms; the plan digest does not include the harness or
  instrument hashes).
- **Unaffected.** Arms, toggle, fixture, judge, seeds, order, providers,
  execution budget, analyses, exclusions, and the rubric appendix are
  unchanged. The pilot routing check is strengthened to verify, per alias,
  Arm A's requested model, the B/C `env_model`, and the archived session
  model (never the response `reported_model`).

## 15. Pre-data protocol-feasibility amendment — rubric rater aliases (2026-11-30)

**Status: pre-data.** No v3 campaign cell has run and no rubric score
exists.

- **Failure.** §10 as first frozen required "two independent LLM raters
  using different model aliases from the generation model (never a
  generation alias)". That is infeasible on this service: the CSU endpoint
  exposes exactly DeepSeek, GLM, and Qwen, all three of which generate
  cells in this campaign; no non-generation alias exists, a local Ollama is
  not installed, and the ambient `ANTHROPIC_AUTH_TOKEN` is a paid
  coding-agent credential that the harness deliberately scrubs and the $0
  cost basis excludes.
- **Fix (protocol only).** Cross-alias raters: a workflow generated by
  alias G is rated by the other two aliases (never G; the two rater slots
  differ). The design is balanced across generators. Blinding, the frozen
  prompt, the 1–5 anchors, the recorded prompt hash/seed, the reliability
  floor, and the human spot-check are unchanged. The rubric remains a
  sensitivity, never the primary.
- **Limitations made explicit.** The raters share the generators'
  service/family, so the rubric is exploratory and not independent and
  cannot exclude shared-family bias. Below the reliability floor it is
  descriptive only; if no rater can run, it is reported as "not executed"
  — never fabricated and never claimed independent.
- **Hash impact.** This file is the pre-registration; no instrument,
  harness, fixture, or cell-plan hash covers it. Those pins are unchanged
  (harness `abd7b27a…`, instrument `4de00d2b…`, fixture `5c7d882a…`, cell
  plan `c270e581…`). No outcome was exposed; the primary analysis is
  unaffected.

## 16. Pre-rubric-data implementation decisions — sample, pass cutoff, reliability estimator (2026-12-02)

**Status: pre-rubric-data.** No rubric score exists and no rater call has
been made. The campaign's primary analysis is unaffected. This section
fixes the implementation details §10 left open, before any rubric data; the
harness that implements it (`eval/frontier/rubric_sensitivity.py`) is
provider-free and its tests make no network call.

- **Sample frame and size.** The frame is the 33 specified v3 intents
  (vague intents excluded) × the 3 arms (A `unconstrained`, B
  `syntax-only`, C `full-contract`) × campaign seed 1 × the three generator
  aliases. The rubric sample is 10 of the 33 intents, stratified by tier:
  2 easy, 4 medium, 4 hard. Tier quotas are filled in easy → medium → hard
  order. If a tier has fewer specified intents than its quota, all of that
  tier is taken and the remainder is filled from the other tiers in
  medium → hard → easy order. Within each tier, domain novelty wins: at each
  pick, a candidate whose domain is not yet in the selected set is
  preferred, and ties are broken by a seeded shuffle with
  `RUBRIC_SAMPLE_SEED = 20261202`. Selection is by intent; every selected
  intent contributes its three arms at seed 1 for each generator alias.
  The ceiling is 10 × 3 × 3 = 90 workflows / 180 ratings, which is the top
  of §10's pre-registered 45–90 workflow target and keeps all three
  generator aliases represented for the balanced cross-alias design and
  the per-generator breakdown. The 10-intent sample is deliberately sized
  to stay within that range rather than exceed it. The frozen selection at
  `RUBRIC_SAMPLE_SEED = 20261202` is, in intent-id order: `atac-genrich`,
  `chipseq-diffbind`, `epi-tobias-footprinting`,
  `meth-bwameth-methylkit`, `mgn-mothur-16s`, `qc-bbduk-phix`,
  `qc-chopper-nanostat`, `rnaseq-rsem-star`, `scrna-fastmnn-integration`,
  `vc-glimpse2-imputation`; the SHA-256 of the compact JSON id array is
  `sha256:9641a25e89a0da1f7c75f61c7f7ccd13d9a79b641f0969f58149315f39373150`.
  A provider-free test asserts exactly this list and digest.
- **Ratable-only rule.** A selected cell enters the rubric only when its
  `result.json` records `generated = true`, its canonical
  `workflow.oxoflow` exists and is non-empty, and the composed prompt
  passes the blinding check. Every other selected cell is recorded in the
  sample manifest as `no_workflow` (or `blinding_violation`) and is never
  scored 0; 0 remains reserved for "not a workflow". A missing result row,
  a missing artifact, or an unreadable artifact is `no_workflow`, never an
  imputed score.
- **Blinding.** The rater prompt is the §10 blockquote, unwrapped to one
  paragraph with the Markdown code-span backticks removed (they are
  formatting, not content), and with only `<INTENT TEXT>` and
  `<WORKFLOW TEXT>` substituted.
  Nothing is appended: no arm label, model name, run id, path, or layer-(d)
  verdict. The workflow argument is the artifact text only. The frozen
  prompt template SHA-256 is
  `28880e0c1065b54af32d6cf13b5afbb76e1f3992018c1411f741991f1dc815e1`; the
  frozen system message
  (`You are a meticulous bioinformatics methods reviewer. Score only from
  the intent and workflow text supplied in the user message. Return strict
  JSON only, with no prose, commentary, or code fences.`) has SHA-256
  `532717ac204b21a9808861cb8ec8aafc979581a25008babd2cf446b794dca85e`.
  Before any call, the composed prompt is checked for the generating
  alias, the arm label, the cell directory name, and the layer-(d) verdict
  keys; a match makes the cell non-ratable (`blinding_violation`) rather
  than silently shown. Matching is case-insensitive and word-boundary aware
  (`\bGLM\b`), so a legitimate tool name such as `glmFit` does not trip the
  `GLM` alias check. Residual risk: a statistical use of the exact token
  `GLM` in an artifact can still be classified as a blinding violation,
  excluding that cell rather than risking an unblinded rating.
- **Raters.** §15's cross-alias rule applies unchanged: a workflow
  generated by alias G is rated by the other two aliases, never G, and the
  two slots differ (DeepSeek → GLM + Qwen; GLM → DeepSeek + Qwen;
  Qwen → DeepSeek + GLM). The controls are rated by the fixed pair
  DeepSeek + GLM. Every call uses the shared
  `run_eval.openai_chat(creds, model=<alias>, system=<frozen system>,
  user=<frozen prompt>, max_tokens=512, timeout=300, temperature=0.0)` and
  records per-attempt input/output tokens, the reported model (evidence
  only, never an identity criterion), and the attempt index. Raw transport
  text is never recorded or logged; failures are reduced to the categories
  `transport_error`, `empty_response`, `invalid_json`, and
  `schema_invalid`.
- **Presentation order.** For each rater, the ratable workflows are sorted
  by `(intent_id, arm, generator)` and shuffled deterministically with
  `RUBRIC_ORDER_SEED = 20261202`; each workflow's position in both rater
  orders is recorded in the sample manifest. The same workflow text is
  shown to both raters.
- **Parsing and retry.** A response must be a strict JSON object (no
  prose, no code fences) with integer `criterion_1`–`criterion_5` in
  [0, 5] and a string `rationale`. A longer rationale is accepted and
  recorded as-is (its word count is recorded). A transport error, an empty
  response, invalid JSON, or a schema violation triggers exactly one retry
  of the SAME prompt; a second failure records that workflow × rater as
  missing with its error category, and no score is imputed.
- **Pass cutoff.** The categorical outcome is pass when the five-criterion
  total is ≥ 15 (mean ≥ 3); the continuous outcome is the total (0–25).
  The boundary is pinned by test: 14 fails, 15 passes.
- **Reliability.** Cohen's kappa (unweighted) is computed on the
  categorical pass outcome and ICC(2,1) (two-way random effects, absolute
  agreement, single measurement) on the continuous total, over the
  workflows with both rater scores. Each statistic carries a percentile
  bootstrap 95% CI over workflows (2000 resamples, seeded RNG
  `20261202`; kappa and ICC use the same resample sequence). The
  pre-registered floor is `kappa ≥ 0.60` OR `ICC(2,1) ≥ 0.70`. Below the
  floor the rubric is descriptive only and no arm comparison is reported.
- **Control separation.** Every control in
  `negative_controls/negative_controls.json` is scored with the frozen
  prompt using its recorded intent text (resolved from the v2 fixture, the
  corpus's own intent set, with the v3 fixture as fallback). The negative
  group is the three `negative_control` entries; the correct group is the
  `positive_control` and the `over_constraint_control` (both are
  scientifically legitimate workflows). Each control's value is the mean
  over the two fixed raters, and each group's value is the mean over its
  controls. The check passes only when the negative group has mean
  criterion-1 ≤ 2 AND mean total ≤ 12, and the correct group has mean
  criterion-1 ≥ 4 AND mean total ≥ 18. A missing control rating fails the
  check rather than being imputed. A failed check marks the rubric
  validity check failed (scores are still reported) and, per §10's "the
  rubric fails if it cannot separate them", also suppresses the arm
  comparison.
- **Analysis.** Arm comparison runs only when BOTH the reliability floor
  and the control-validity check pass. It reports per-arm rubric-total
  distributions (n, mean, median, IQR) using one value per complete
  workflow (the mean of its two rater totals), a per-generator-alias
  breakdown, and paired Wilcoxon signed-rank tests on matched intents for
  A vs B, B vs C, and A vs C. The paired unit is the intent: each arm's
  value is the mean over that intent's ratable generator aliases, the
  difference is right minus left, and the report includes the median
  difference with a percentile bootstrap CI (seed `20261202`), the W+
  statistic, and a two-sided p-value from the tie- and
  continuity-corrected normal approximation. No multiplicity adjustment
  is applied and every comparison is labeled exploratory.
- **Evidence and sanitization.** The harness writes one JSON document
  (`oxo-flow.rubric-sensitivity/v1`) with the format version, the prompt
  and system-prompt SHA-256 and the intent/control fixture hashes, the
  seeds and resample count, the sample
  manifest (intent, tier, domain, arm, seed, generator, raters, workflow
  SHA-256, ratable flag/reason — no paths), every raw score, rationale,
  per-call usage, reported model, and attempt record, the missing
  workflow × rater records, the reliability statistics and CIs, the control
  scores and separation verdict, the per-arm/per-generator/paired
  statistics (when run), the usage totals, any sanitization warnings (for
  example a too-short API key that was not verbatim-redacted), and the
  limitations. Evidence
  is serialized with `sort_keys` so identical inputs and responses yield
  byte-identical JSON; there are no timestamps. Absolute paths are
  redacted; scheme URLs (including the provider endpoint) are redacted by
  pattern; an API key shorter than 8 characters is not verbatim-replaced
  and produces a sanitization warning. The provider endpoint and API key
  are never included in evidence. An optional Markdown appendix renders
  the same sanitized evidence.
- **CLI overrides are sensitivity-only.** `--sample-seed`, `--order-seed`,
  `--bootstrap-seed`, and `--bootstrap-resamples` exist only for sensitivity
  analyses; the formal appendix must use the frozen defaults (`20261202`,
  `20261202`, `20261202`, 2000). The evidence records the actual values used
  in `protocol.sample_seed`, `protocol.order_seed`,
  `protocol.bootstrap_seed`, and `protocol.bootstrap_resamples`. The
  sampling seed only selects the intent set and is recorded in
  `protocol.sample_seed`; each sample-manifest entry's `seed` field is the
  campaign seed (1), not the sampling seed. The frozen 10-intent id list
  and digest above are defined for the default sampling seed.
- **Fail-closed behavior.** A missing or non-directory results path, an
  empty results directory, a result row with unknown/missing fields, a
  non-v3 row (no `method_steps_pass`), an unknown intent id or variant, a
  malformed cell directory, a duplicate cell, a malformed control corpus
  (missing file, unknown role, unresolvable intent, no negative or correct
  control), or an unreadable fixture/corpus file errors with a clear
  message, exits non-zero, and writes nothing. Inputs are validated before
  any provider credential is loaded or any rater call is made.
- **No claim of independence.** §10's and §15's limitations stand: the
  raters share the generators' service/family, the rubric scores text
  rather than execution, the sample is small, and the human expert
  spot-check remains the independent validity anchor when available. The
  failing-separation and below-floor cases are reported, never papered
  over; if no rater can run at all, the appendix is "not executed".
- **Scope.** This section changes no arm, toggle, fixture, judge
  semantics, cell plan, seed, or primary analysis. No rubric score exists
  and no rater call has been made; the harness implementation and its
  tests are provider-free. The §12 pins are unchanged (harness
  `abd7b27a…`, instrument `4de00d2b…`, fixture `5c7d882a…`, cell plan
  `c270e581…`).

## 17. Pre-rubric-data amendment — rater output budget and transport retry policy (2026-12-02)

**Status: pre-rubric-data.** No rubric score exists and no rater call has
been made against the sample or the controls. The primary campaign
completed on 2026-12-02 and is analyzed separately; this section touches
only the rubric appendix's call mechanics. A feasibility probe on
2026-12-02 ran the frozen §10 prompt against a synthetic, non-sample
workflow:

- At `max_tokens = 512` a thinking-style backend can spend the entire
  budget on reasoning and return empty content (Qwen: 512 output tokens,
  empty text), which the strict parser correctly rejects. At
  `max_tokens = 8192` the same prompt returned parseable strict JSON
  (Qwen: 217 output tokens; GLM: 2110), so the budget, not the output
  contract, was the failure.
- Rapid consecutive calls returned `HTTP 429: Too Many Requests` for two
  aliases, so one same-prompt retry cannot reliably distinguish a
  throttled call from a missing rating.

**Changes (call mechanics only; no scoring semantics).**

- Rater calls use `MAX_TOKENS = 8192` (was 512). The output contract is
  unchanged (five criteria plus a rationale); the larger ceiling is inert
  for backends that stop early and prevents reasoning from truncating the
  answer.
- Transport failures (HTTP 429/5xx, timeouts, connection errors) get up
  to `TRANSPORT_ATTEMPTS = 3` attempts with 2 s / 8 s backoff;
  invalid/empty content keeps the §16 one-retry policy
  (`CONTENT_ATTEMPTS = 2`). Scores are still never imputed: a
  still-failing workflow x rater is recorded missing with its error
  category.
- Consecutive rater calls are paced by 1 s (`RATER_CALL_DELAY_S`) to stay
  under the free service's rate limit. Every attempt, its usage, and its
  error category are recorded in the evidence; the probe calls are
  discarded and contribute no score.

**Unchanged.** Criteria, anchors, the frozen prompt and system hashes
(`28880e0c…`, `532717ac…`), the sample (10 intents, `9641a25e…`),
cross-alias raters, control separation bounds, the kappa/ICC estimators,
the reliability floor, the analysis plan, and every §12 pin. No
primary-campaign parameter or analysis changes; the primary result is
unaffected.

## 18. Post-data label correction — pooled secondary test (2026-12-10)

**Status: post-data.** The v3 primary campaign completed on 2026-12-02 and
its analysis is committed. This section does not change the primary
analysis; it corrects the reported name of the secondary statistic so it
matches what the frozen instrument actually computes.

- **Finding.** The §12 freeze names the secondary test
  `pooled_provider_stratified_exact_sign_test`. The instrument's
  `pooled_provider_stratified` block computes
  `exact_two_sided_binomial_p(total_b, total_c)` over the summed discordant
  counts of the three provider strata. That is a pooled (unstratified)
  exact sign test: the per-provider discordant totals are displayed in the
  strata table, but no stratified p-value enters the pooled statistic. The
  old label therefore overstated the analysis.
- **Correction.** The reported `test` is now `pooled_sign_test`; the frozen
  label is retained verbatim as `secondary_test_preregistered_label`, and
  `secondary_test_status = "post_data_label_correction"` is recorded in the
  plan and report. The report adds an explicit independence caveat:
  discordant pairs pooled across providers can repeat the same task across
  aliases, so the pooled binomial independence assumption is approximate;
  the van Elteren sensitivity reweights providers but does not model
  within-task correlation.
- **Numeric impact: none.** The secondary b/c counts (14/29), exact p
  (0.0315), van Elteren p (0.0187), and asymptotic p (0.0222) are unchanged.
  The primary per-provider McNemar + Holm results are unchanged. The
  committed stats JSON and Markdown were regenerated from the same input
  dataset and differ only in the name/description, the added status and
  caveat, and the instrument hash.
- **Interpretation.** Under §11, a post-data change makes the affected
  analysis exploratory. The pooled statistic is therefore reported as a
  **post-data label correction**, not as the pre-registered stratified
  test; any stratified interpretation is exploratory. The primary
  per-provider analysis remains pre-registered and unaffected.
- **Hash.** The prior instrument pin `4de00d2b…` is superseded. The
  new final SHA-256 of `eval/frontier/statistical_report.py` is
  `b304e9998849fe5b6cbe62653d9008c6ee9929c4246b8ae6250be1d6ce744f00`.
  The fixture (`5c7d882a…`), harness (`abd7b27a…`), cell plan
  (`c270e581…`), and judge semantics are unchanged. Earlier sections
  (§14–§17) keep the pins that were current when they were written; this
  section supersedes the instrument pin only.
- **Scope.** No cell was re-run, no data were re-collected, no exclusion
  changed, and no result was selected or discarded. The change is a
  labeling and disclosure correction, and it is recorded before the
  report is presented as publication-facing evidence.
