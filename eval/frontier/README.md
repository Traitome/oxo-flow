# AI Generation Frontier Benchmark (issue #342 / proposal P6)

Measures the **quality/cost frontier** of the AI pipeline-generation paths
with cumulative, deterministic judge layers: (a) the engine's three static
gates, (b) gates plus a named-tool fidelity check, and (c) gates + fidelity
plus a narrow per-intent wrong-method guard. Layer (c) is the primary
success outcome for intent set v2; the layers never trade one for another
(an artifact that fails a gate fails every layer). Judging never uses an
LLM, so numbers are cheap and reproducible given the same artifacts. See
[Judging semantics](#judging-semantics-v2-l3b-of-1445) for what each layer
does and does not certify — the short version is that none of them certifies
scientific, methodological, or execution correctness.
The `unconstrained` arm is pinned to temperature 0 where the provider
honors it but is not fully reproducible across providers or runs. The
`syntax-only` and `full-contract` arms run the real binary and inherit the
engine's `[ai] temperature` config (unset = provider default), so the arms
may sample at different temperatures.

This complements the gold-set evaluation in [`eval/`](../README.md) and
[docs/guide/src/reference/ai-eval.md](https://traitome.github.io/oxo-flow/latest/reference/ai-eval/):
that system scores coverage against reviewed gold rows on a single
generation path; this one compares **paths and models** (quality per token
spent) on a tiered intent set, which is the evidence base for the #342
unification proposal and its TeamProfile tiers.

## Method

| | variants (pre-registered three-arm ablation, plan:109-111) |
|---|---|
| `unconstrained` | **Arm A** — direct LLM generation from a single-shot naive prompt (7 generic rules, no tools, no knowledge injection) — the unconstrained baseline |
| `syntax-only` | **Arm B** — `oxo-flow template --ai` (PipelineGenAgent + knowledge tools + tool-calling loop) with TOML/DAG syntax + structural feedback only; BioTypes (`TYPE-*`) and scientific-preflight (`SCI-*`) / deep-check (`D00*`) feedback OFF |
| `full-contract` | **Arm C** — same as Arm B plus the engine's BioTypes + scientific-preflight + deep-check contract feedback loop (`--ai-contract-feedback`), restricted to blocking findings (advisory D003/D004, TYPE-008/009/010, and operational SCI advisories are not fed back; issue #1445 L3c) |

Arm B and Arm C go through the SAME `template --ai` path and differ by an
actual engine feedback toggle, not a label: `full-contract` passes
`--ai-contract-feedback`, `syntax-only` does not (the CLI default).

Gates (exit 0 = pass, machine-readable JSON captured per run):

1. `oxo-flow validate --json` — structure / DAG / wildcard syntax
2. `oxo-flow dry-run --json` — expansion preview, resource audit
3. `oxo-flow lint --json` — best practices

Fidelity: each intent's `requires` entry must appear in the generated
artifact as a whole word (case and separators inside a name are flexible:
`fastq_screen` = `fastq-screen` = `FastQ Screen`; `bismark` matches
`bismark_genome_preparation`, but `fast processing` does not match `fastp`
and `first array` does not match `star`). The closed semantic alias set is
`featurecounts`/`subread`, `deeptools`/`bamCoverage`,
`krona`/`ktImportTaxonomy`, `rctd`/`spacexr`,
`strelka2`/`strelka`/`configureStrelkaSomaticWorkflow`,
`manta`/`configManta`, `sniffles2`/`sniffles`, `star`/`STARsolo`,
`humann`/`HUMAnN3`, `metaphlan`/`MetaPhlAn4`,
`spaceranger`/`Space Ranger`, `cellranger`/`Cell Ranger`,
`cellranger-arc`/`Cell Ranger ARC`, `bwameth`/`bwa-meth`,
`sicer2`/`sicer`, `maxbin2`/`run_MaxBin.pl`;
`picard|gatk` alternates cover tools GATK4 absorbed. `cellranger` is
deliberately not satisfied by the Cell Ranger ARC product
(`cellranger-arc`/`Cell Ranger ARC`), a distinct multiome assay;
`cellranger-arc` remains its own canonical requirement. This is a text
check — it detects a workflow that never names a required tool, not
biological correctness.

Method guard (v2, layer c): an intent may declare an optional `forbids`
list naming a tool/method that the independent intent audit identified as
clearly **wrong** for that assay. Only `wgbs-bismark` declares one — `bwa`,
because bwa-mem is not bisulfite-aware — and no other intent is padded with
speculative prohibitions. The guard reuses the fidelity matcher
(boundary-aware, case/separator-tolerant, expanded through the documented
alias set in both directions) over the whole artifact: `bwa mem`, `bwa
index`, `bwa-mem2`, and `BWA` all match, while the legitimate bisulfite
aligner spellings `bwameth`, `bwameth.py`, `bwa-meth`, and `bwa meth` do
not (a distinct token is not spliced, and `bwa-meth` is a documented
compound exception for the package of the same aligner). The guard is
fail-closed textual presence — a comment or an `echo` that names a
forbidden tool fails the cell — and it is not a scientific judge: it only
encodes the specific audit findings, and it does not inspect invocations.
A correct WGBS workflow and a legitimate alternative such as
`bwa-meth`/`bwameth.py` + MethylDackel are covered as controls in
[`negative_controls/`](negative_controls/).

Token accounting: `syntax-only` and `full-contract` read the AI session archive
(`~/.oxo-flow/ai_sessions/*-template-*.json`); `unconstrained` reads the
provider response usage. Cost is derived from the price table in
`run_eval.py` (defaults mirror the repo constant in `oxo-flow-ai/src/types.rs`).

## Judging semantics (v2, L3b of #1445)

Every artifact is scored on three **cumulative** layers, and every reported
number says which layer it was scored under. The layers are nested: (b)
includes (a), and (c) includes (b). This layer set is **judge v2**; the
2026-11-28 campaign used **judge v1** (gates + fidelity, no guard).

| Layer | Computed from | Certifies | Does NOT certify |
| :--- | :--- | :--- | :--- |
| (a) gates only | `validate`, `dry-run`, `lint` exit 0 | engine-acceptable structure (DAG, wildcard syntax, resource declarations); lint warnings do not fail | tool choice, method, flags, or that the workflow could execute |
| (b) gates + fidelity | (a) AND every `requires` entry is named | the requested tool names appear somewhere in the artifact (normalized, boundary-aware) | that the tools are invoked correctly, or that the method is valid |
| (c) gates + fidelity + method guard | (b) AND no `forbids` entry is named | the specific audit-identified wrong methods are absent | general scientific correctness, biological validity, or execution correctness |

Layer (c) is the primary success outcome for intent v2. `statistical_report.py`
reports the per-arm pass counts for (a), (b), and (c) side by side and isolates
the *guard-only blocks* (cells that reach layer (b) and fail only the guard);
`run_eval.py` writes the same decomposition into `report.md`. Historical v1
rows without an explicit guard verdict are labeled "judge v1: gates +
fidelity" and their layer (c) equals layer (b) — the guard is never
retroactively applied.

What the judge is: a deterministic, cheap, reproducible proxy for "the engine
accepts it and it names what was asked". What it is not: a scientific reviewer.
A gate-passing, fidelity-passing workflow can be scientifically invalid, and the
2026-11-28 v1 campaign produced exactly such a case (below).

### The WGBS counterexample

The v1 `wgbs-bismark` intent named bwa-mem; the independent audit flagged it as
FLAWED (BWA is not bisulfite-aware). In the 2026-11-28 campaign, Arm B seed 1
built a BWA index, aligned with `bwa mem`, and fed that BAM to
`bismark_methylation_extractor`; Arm B seed 2 used the correct Bismark/Bowtie2
backend. **Both passed the three gates and the fidelity check.** v2 fixes the
prompt and adds the narrow guard; the companion fixture
`negative_controls/wgbs_bwa_bismark.oxoflow` reproduces the invalid artifact
without any provider call: it passes (a) and (b), and fails only (c).

### Known blind spots

- **Text matching, not execution.** A workflow that names a tool without
  running it passes (b) and (c). The `shell_only_skeleton` negative control is
  a placeholder `echo` that mentions fastqc: it passes every layer. This is a
  measured limit of the proxy, not a bug that can be fixed by a threshold.
- **Compound and prose names.** The matcher is boundary-aware within one tool
  name, but it cannot distinguish a command from a comment, a description, or
  an `echo`; all count. Conversely, an undocumented spelling is not matched.
- **Gate correlation.** The three gates overlap heavily; "all three" is
  effectively one structural gate. `lint` is not run with `--strict`, and
  scientific-preflight findings do not fail `dry-run`.
- **Narrow guard coverage.** Only intents with declared `forbids` get layer
  (c) beyond layer (b); only `wgbs-bismark` declares one. Wrong methods for
  undeclared assays, wrong parameters, and wrong tool flags remain invisible.
- **Ambiguous intents.** V2 corrected the audit's AMBIGUOUS findings, but a
  prompt can still admit several defensible pipelines; the benchmark scores
  the named-tool subset, not the space of valid designs.
- **Provider/model identity.** The resolved model may be an endpoint alias, and
  Arms B/C inherit the engine's `[ai] temperature`; see the limitations below.

### Measured layer redundancy and the ground-truth plan

The v3 campaign measured how little discriminating work some layers do:
layer (b) equals layer (a) for every arm, the guard (c) blocked exactly
1 B / 0 C cell, and layer (d) is satisfied by a comment or `echo` naming
the keyword (the `shell_only_skeleton` control above). The layers are kept
— two campaigns are not enough evidence to delete cheap guards — and the
full numbers, the corrected status of the historical v1 `wgbs-bismark`
counterexample (fixed in v2, absent from v3), and the keep decision are
documented in `docs/guide/src/reference/ai-eval.md` ("Cumulative judge
layers"). The deterministic outcome the product guarantees (parse /
`validate` TYPE-001 / plan admission E005) is pinned separately by the
provider-free `contract_controls/` corpus (`test_contract_controls.py`),
and the execution-verified secondary outcome that would eventually give
the text layers a ground truth is pre-registered, unexecuted, and
cost-bounded in
[`EXECUTION_LAYER_PREREGISTRATION.md`](EXECUTION_LAYER_PREREGISTRATION.md).

### Negative-control corpus

Provider-free hand-written controls under
[`negative_controls/`](negative_controls/) pin the layer verdicts
(`test_negative_controls.py` re-runs the three gates when an engine binary is
available and fails on drift). `gate_evidence.json` records the gate exits.

| Fixture | Intent | (a) gates | (b) +fidelity | (c) +guard | Role |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `wgbs_bwa_bismark.oxoflow` | `wgbs-bismark` | pass | pass | **fail** | invalid BWA→Bismark counterexample; guard catches it |
| `rnaseq_bowtie2.oxoflow` | `rnaseq-star` | pass | **fail** | fail | wrong aligner; fidelity catches it |
| `shell_only_skeleton.oxoflow` | `qc-fastqc` | pass | pass | **pass** | residual blind spot: names fastqc, never runs it |
| `wgbs_bismark_correct.oxoflow` | `wgbs-bismark` | pass | pass | pass | positive control: correct method survives the guard |
| `wgbs_bwameth_methyldackel.oxoflow` | `wgbs-bismark` | pass | fail | pass | over-constraint control: legitimate alternative, guard does not fire |

The two controls are as important as the negatives: a guard that rejected the
correct Bismark/Bowtie2 path or the legitimate `bwameth` alternative would be
an over-constraint, and the tests fail if either verdict flips.

## Usage

```bash
# credentials: ANTHROPIC_BASE_URL / ANTHROPIC_AUTH_TOKEN / ANTHROPIC_MODEL
# from env, or from ~/.oxo-flow/ai_config.json (never from shell rc files;
# values are never printed)

python3 run_eval.py                          # all 36 intents x unconstrained,syntax-only,full-contract
python3 run_eval.py --intents-version v1     # historical v1 fixture (2026-11-28 campaign)
python3 run_eval.py --order interleaved      # new-campaign run order (arms adjacent)
python3 run_eval.py --filter rnaseq-star     # subset
python3 run_eval.py --models deepseek-chat   # model axis (quality/cost frontier)
python3 run_eval.py --variants unconstrained # cheapest sweep
python3 run_eval.py --seeds 2                # 2 seeds per cell (variance)
python3 run_eval.py --profile full           # Scientist Team roles (compact is default)
python3 run_eval.py --binary /path/oxo-flow  # pin the binary for a whole campaign
python3 run_eval.py --creds-from config      # spend only the operator's oxo-flow provider
python3 run_eval.py --arm-a-protocol openai  # bare Arm A prompt over OpenAI chat-completions
python3 run_eval.py --intents my-set.json    # explicit fixture (records its SHA-256)
```

### Provider identity and protocol adaptation (issue #1395)

Arm A's prompt is fixed, but its wire protocol follows the resolved
provider: `claude` uses the Anthropic Messages protocol, while
`openai` / `deepseek` / `ollama` use an OpenAI-compatible
chat-completions call (`--arm-a-protocol` can pin either explicitly).
Arms B/C run the real CLI under a child environment that pins
`OXO_FLOW_AI_PROVIDER` plus the generic `OXO_FLOW_AI_API_KEY` /
`OXO_FLOW_AI_API_URL` / `OXO_FLOW_AI_MODEL` trio from the resolved
source; every ambient provider credential (`ANTHROPIC_*`, `OPENAI_*`,
`DEEPSEEK_*`, `OLLAMA_*`) is scrubbed first, so a host shell's unrelated
agent token is never spent. `--creds-from config` makes the operator's
`~/.oxo-flow/ai_config.json` authoritative; `auto` keeps the historical
env-then-config precedence.

Each engine run writes `argv.json`, and `results.json` records the
provider kind, requested and reported model (an endpoint alias that
routes to a different backend model is visible, never substituted), the
per-run argv, content hashes of the binary, harness, and intent file,
and the judge's declared scope (`judge.layers` / `judge.method_guard`). `statistical_report.py` reports the cumulative success decomposition per arm
(gates only / gates + fidelity / gates + fidelity + method guard), the
pre-registered primary (exact McNemar + Holm) and, as a sensitivity, the
continuity-corrected Edwards chi-square, plus a seed-clustered intent-level
sensitivity table.

> Analysis-plan note (2026-11-28): the pre-registration and the frozen
> harness commit `c12557dc` (original pre-rebase `f4b6c979`) both use
> exact McNemar + Holm as PRIMARY; Edwards + Holm is the sensitivity. An
> intermediate revision (original hash `c7f0990b`, rebased as
> `5e9700f8`) relabeled Edwards as primary after data collection; the
> independent review identified that as a post-data change and it is
> withdrawn. Both are reported for every contrast.

### Governed execution (2026-11-28, issue #1395)

The first pre-registered three-seed execution (36 intents × 3 arms ×
3 seeds = 324 cells) is reported in
[`docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md`](../../docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md).
Those numbers are **judge v1** (gates + named-tool fidelity; no method guard)
and are not re-scored: layer (c) did not exist when the campaign ran. Three
operational lessons are pinned there:

- The C arm lost 59/108 cells to one contiguous provider transport
  outage. The harness recorded only `error: "template exited 1"`; the real
  `error sending request` cause was in `session.json` / `cli.log`, so that
  campaign's exit 1s are opaque and still need the session archive.
  Since OPT-11 (issue #1520, systematic-plan §4.1) every failed
  generation also records a per-cell `failure` object —
  `{class, detail}` with classes `http_{status}`, `rate_limited`,
  `send_error`, `timeout`, `max_rounds_exhausted`, `extraction_failed`,
  `cli_nonzero`, `unknown`, the detail sanitized of provider endpoints —
  so FUTURE captures are self-describing without artifacts, and
  `run_eval.py --integrity-summary results.json` renders the §4.6
  integrity summary (class counts, infrastructure rate per arm/provider,
  arm imbalance vs the plan thresholds, recorded `arm_sampling`
  budget) from a results.json alone. Frozen v2/v3 rows predate the field
  and report as `unclassified`; they are never re-scored. The recorded
  `binary_sha256` is now stamped at campaign LAUNCH (with `binary_mtime_ns`),
  so a rebuild that lands mid-campaign can no longer silently change what
  later cells ran (systematic-plan §4.5; v3 could only prove this
  forensically).
- Gate success is not loop completion. Ten of C's 49 gate successes
  ended with a failed AI session: 9 exhausted the correction-round budget
  after advisory D003/D004 reference/binary warnings were fed back as
  hard failures, and 1 ended in a transport error after producing the
  workflow. The gate-level per-protocol subset is null (B 47/48 vs
  C 48/48, p = 1.0); the session-level subset is C 39/48 vs B 48/48
  (exact p = 0.0039).
- Because the arms ran in serial arm-major blocks, the outage correlated
  with the C block. The intention-to-treat B > C result is therefore
  **not** a contract-feedback effect. The harness now exposes
  `--order interleaved`, which keeps each intent's arms adjacent so an
  outage cannot remove one arm's contiguous tail; a future campaign should
  pin it.

That campaign used the v1 fixture and the historical all-36 reporting
convention (vague cells counted in their base tiers and paired tests). Its
committed `-stats.json`/`-posthoc.json` artifacts are **historical evidence
and are not regenerated**. The corrected v2 fixture and the vague-exclusion
reporting contract were frozen in
[`GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md`](GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md),
and the v2 campaign has since been executed and merged (#1462; evidence
[`ai-synthesis-ablation-v2-20261129-194255.md`](../../docs/superpowers/audits/ai-synthesis-ablation-v2-20261129-194255.md),
raw results under `eval/frontier/results/governed-v2-20261129-194255/`).
On the pre-registered specified-intent primary at layer (c), Arm A 0/99,
Arm B 72/99, Arm C 71/99; the Arm C-vs-B exact McNemar was b=7/c=8,
p=1.0 (per-protocol N=80, b=4/c=7, p=0.549). V2 is **not held out** and
supports no publication claim; C was **not superior** to B.

The held-out fixture for the next campaign is intent set v3
([`intents-v3.json`](intents-v3.json), SHA-256 `5c7d882a…`). Its primary
success layer is layer (d) `gates_fidelity_method_steps_method_guard`
(named-tool fidelity + the declared method steps + the narrow method
guard); the v3 freeze is
[`GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md`](GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md).
The v3 campaign completed on 2026-12-02 (648 cells): the per-provider Arm B vs Arm C primary was null (exact p = 0.1460 / 0.4545 / 0.3018, Holm non-significant), and its engine-arm failures were dominated by provider infrastructure, so the ITT rates are not capability estimates. The report is `docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md`; a stable-provider rerun is planned in `GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`.

The default for new campaigns is intent set **v2**
([`intents-v2.json`](intents-v2.json)); [`intents.json`](intents.json) is
the frozen v1 historical fixture used by the 2026-11-28 campaign. The v2
fixture spans 12 domains across three complexity tiers (5 easy / 14 medium
/ 17 hard) with the same 36 ids as v1, plus three deliberately
under-specified intents (`"vague": true`) used to measure how well a
profile standardizes ambiguous requests. V2 corrects the independent
post-hoc audit's 1 FLAWED (`wgbs-bismark`), 10 AMBIGUOUS, 6 GATE-UNFAIR,
and 1 DUPLICATE findings: every `requires` entry is named in its intent
text, package vs executable spellings are normalized, and `chipseq-broad`
is differentiated
from `chipseq-macs2`. The `audit_corrections` array records each change.
The v1 fixture's SHA-256 is frozen (`76136532…`) and pinned by the contract
test; do not rewrite it.

Vague cells are reported on their own row and are **excluded from every
tier aggregate and from the primary paired tests**. `run_eval.py` excludes
them from the tier table and prints a specified-only aggregate beside the
all-cells line; `statistical_report.py` computes the primary analysis over
specified intents only, reports the vague cells descriptively, and keeps a
clearly labeled all-cells sensitivity. The counts in this paragraph and the
v1 freeze hash are gated against the fixtures by
`test_intents_contract.py`.

Thinking-style backends (e.g. DeepSeek behind an Anthropic-compatible
endpoint) truncate before the TOML is written if the output budget is too
small — reasoning blocks consume it. The default is 16384 (raised from the
old 4096, which thinking backends consumed entirely); raise it further only
for extreme reasoning lengths.

Results land in `results/<stamp>/` (gitignored): one directory per run
(generated workflow, gate JSON/stderr, CLI log, session snapshot), plus
`results.json` (machine-readable) and `report.md` (aggregated pass@1,
tokens, cost, latency).

## Interpreting

- Success at layer (c) (gates + fidelity + method guard) is the primary
  quality metric for intent v2; `all-gates pass@1` and gates + fidelity are
  reported alongside it as the lower cumulative layers (deterministic).
- `unconstrained` vs `syntax-only` vs `full-contract` is the pre-registered
  matched three-arm ablation (plan:109-111). Arm B vs Arm A isolates the
  rich prompt + tool loop over a bare prompt (the #342 prompt/tool-loop
  axis); Arm C vs Arm B isolates the engine contract feedback loop
  (BioTypes + scientific-preflight + deep-check). (Historical note: the
  unconstrained arm was named `minimal` and described as the web chat
  prompt before #948 P2-4; since #342 every product surface, web chat
  included, runs the unified `PipelineGenAgent`, so no product path uses
  the naive prompt anymore — the rows in PILOT_FINDINGS.md labelled
  `minimal` are this arm under its old name, and the old `cli` label is
  the `syntax-only` arm.)
- The `model` axis gives a quality/cost frontier for the `TeamProfile`
  tiers (Full vs Compact) proposed in #342.
- Gate failures carry structured error codes (e.g. `E017` unknown key),
  which classify failure modes without any LLM involvement.

## Known limitations

- Intent set is 36 (3 of them deliberately vague); still small enough that
  single-seed absolute numbers wobble — quote the multi-seed aggregates.
- Judging is deterministic and multi-layer (gates → fidelity → v2 method
  guard), but it certifies structural validity, named-tool presence, and
  the absence of declared wrong methods — **not biological or methodological
  correctness**, and never execution correctness. The 2026-11-28 v1 audit
  found a gate-passing `wgbs-bismark` workflow that aligned bisulfite reads
  with bwa-mem (invalid); v2 corrects that prompt and adds the narrow guard,
  but both the fidelity and guard checks remain text checks (see
  [Judging semantics](#judging-semantics-v2-l3b-of-1445)). Only the
  unconstrained arm is pinned to temperature 0 — the
  `syntax-only`/`full-contract` arms inherit the engine's `[ai]
  temperature` (unset = provider default), and an Anthropic-compatible
  endpoint may still sample non-deterministically, so identical reruns can
  produce different workflows. Unconstrained numbers in PILOT_FINDINGS.md
  were drawn at provider default temperature (pre-pinning), so they are
  not strictly comparable to post-pinning runs.
- The resolved model may be an endpoint ALIAS: the provider can route
  `DeepSeek` (or any other alias) to a different backend model. The
  reported identity is recorded per run (`reported_model`), and cost is a
  static price-table estimate, not a billing receipt.
- The harness defaults to the historical fixed arm-major order (model →
  arm → intent → seed). A time-varying provider or a warm-cache effect can
  therefore confound arms — the 2026-11-28 C arm lost 59/108 cells to one
  contiguous outage for exactly this reason. `--order interleaved` keeps
  each intent's arms adjacent and is the frozen order for the v2 campaign;
  it does not randomize across intents, so intent-level time drift remains
  an unmeasured limitation. `results.json` records the order and a
  `cell_plan_sha256` of the exact plan.
- The historical v1 campaign counted vague cells in their base tiers and in
  the paired tests (the double-count disclosed in the 2026-11-28 report).
  That report and its committed statistics are historical evidence. The v2
  reporting contract excludes them from the primary analysis; see the
  population-handling section above.
- Since the #342 unification, `--ai-max-retries` sizes the orchestrator's
  combined tool + correction-round budget, and engine validation feeds the
  loop; numbers above the unification marker in PILOT_FINDINGS.md were
  produced by the pre-unification paths.
- `--profile full` measures the Scientist Team roles (contract, curator,
  review); each role's marginal value is only interpretable against the
  compact profile on the SAME model, seeds, and ceilings. It is a product
  feature, NOT an ablation arm — it does not select Arm C. The Arm B / Arm
  C split is the `--ai-contract-feedback` engine toggle, independent of
  `--profile`.

## Rubric control calibration (`run_rubric_calibration.py`, issue #1520 OPT-14)

Implements the systematic-plan §7 redesign after the v3 rubric appendix
failed its control-validity check: the frozen rubric raters (the same
byte-pinned prompt, never reworded at freeze time) are calibrated against a
frozen 12-control corpus BEFORE any campaign workflow is scored. The corpus
(`rubric_calibration/`) holds one intended-correct and one intended-wrong
control per paired v3 intent; the v3 over-constraint-control role is retired
because an intent-legitimate but intent-divergent pipeline is ambiguous by
construction under the criterion-1 bound. Correct controls pass all three
engine gates (`gate_evidence.json` pins the binary and per-gate exits);
gate-passing is design intent, not verified scientific correctness — the
round-1/2 calibration found residual non-gate-detectable defects in the meth
control (methylKit `methRead` import arguments; bwa-meth indexing) that
revision 2 left unfixed under the one-rebuild budget, and a later revision
must repair them. Fixture texts carry neutral headers only, so nothing leaks
an expected verdict into a rater prompt.

```bash
python3 run_rubric_calibration.py \
    --protocol rubric_calibration_protocol.json --dry-run \
    --out-json results/rubric-calibration-dryrun.json
python3 run_rubric_calibration.py \
    --protocol rubric_calibration_protocol.json --creds-from config \
    --out-json results/rubric-calibration-live.json \
    --out-md results/rubric-calibration-live.md
```

`--provider-env <file>` parses (never sources, never echoes) an env file for
`OXO_FLOW_AI_API_KEY`/`OXO_FLOW_AI_API_URL`, `CSU_API_KEY`/`CSU_API_BASE`,
`OPENAI_API_KEY`/`OPENAI_BASE_URL`, or
`ANTHROPIC_AUTH_TOKEN`/`ANTHROPIC_BASE_URL` (first complete tier wins; the
endpoint must be OpenAI-compatible — the wire protocol every campaign rater
call used). Gates (frozen in `rubric_calibration_protocol.json`, hash-pinned
and cross-checked by the runner): correct controls criterion-1 mean ≥ 4 and
total mean ≥ 18; negative controls criterion-1 mean ≤ 2 and total mean ≤ 12;
the same bounds on every control individually; reliability floor kappa ≥ 0.60
OR ICC(2,1) ≥ 0.70 (exact v3 appendix primitives, complete pairs, never
imputed). Any missing control rating makes the run `invalid_missing` (fail
closed; re-execute under the SAME frozen protocol). A `pass` verdict licenses
arm scoring under the frozen rubric; every other outcome states DO NOT SCORE
ARMS. The calibration scores controls ONLY — it never produces an arm
comparison, never edits frozen v3 evidence, and never makes the rubric a
primary outcome: the rubric stays exploratory and layer (d) remains the
campaign's primary. Pre-registration:
[`RUBRIC_CALIBRATION_PROTOCOL_2026-12-06.md`](RUBRIC_CALIBRATION_PROTOCOL_2026-12-06.md);
the iteration policy allows at most ONE documented rubric rewording cycle
before rubric development ends for this campaign.

**Executed outcome (2026-12-06/07).** Round 1 failed control validity
(`fail_control_validity`); the controls were rebuilt once (revision 2) and
the protocol re-frozen, but three re-attempts of the round-2 run were all
`invalid_missing` (one transport loss; both raters consuming the frozen
8192-token output budget on the VC control in attempt 2, and the GLM alias
again in attempt 3). The controls never passed a complete calibration, so
**the rubric is unscored and arms must not be scored**. The dated record
with every attempt, the residual meth-control finding, the chronology
disclosure, and the revision-3 recommendations is
[`docs/superpowers/audits/rubric-control-calibration-2026-12-06.md`](../../docs/superpowers/audits/rubric-control-calibration-2026-12-06.md).

## Fault-injection repair benchmark (`fault_injection.py`, issue #1164)

A sibling harness measures the fault pipeline end to end — not just static
detection — across 10 seeded fault cases (4 BioTypes contract violations,
3 scientific-preflight guardrail violations, 3 infrastructure resource
faults). It quantifies six independent stages per case:

1. Pre-execution static detection (`lint --json` / `dry-run` text).
2. Diagnostic attribution to the affected rule.
3. Repair-proposal availability.
4. Repair application.
5. Repair verification.
6. Successful workflow execution after repair.

### The executable-repair arm

Stages 4-6 are MEASURED, not declared. For every case the harness writes the
seeded workflow plus an `[ai]`-enabled copy (`auto_fix = "always"`), runs the
REAL CLI:

```bash
oxo-flow run workflow_ai.oxoflow --ai-recover --ai-max-retries 1
```

then parses the engine's repair evidence — the `REPAIR_APPLIED` /
`REPAIR_VERIFIED` narration prefixes and the checkpoint's
`repair_record.applied` / `.verified` when present, with a documented legacy
fallback to the pre-#1164 narration (`✓ Fix applied to …`, `AI fix not
auto-applied: …`) — and finally re-runs the (possibly patched) workflow.
Every false stage carries the exact WHY (which gate rejected the patch, the
provider error, or the rerun exit code).

The AI provider is read from the environment, never hardcoded:
`OXO_FLOW_AI_PROVIDER` + `OPENAI_BASE_URL` / `OPENAI_API_KEY` /
`OPENAI_MODEL` / `OXO_FLOW_AI_TIMEOUT_SECS` (or the Anthropic/DeepSeek
equivalents). Without a provider the arm runs in DRY mode: the provider is
pinned to `disabled` in the child environment (an explicit `disabled`
always wins, so a host's saved `~/.oxo-flow/ai_config.json` cannot fire a
live call), and stages 4-6 report false with reason "provider not
configured" — never fabricated. Dry mode is deterministic: repeated runs
produce byte-identical measured fields.

### Stub tool design

The repaired workflow must be able to genuinely re-run to success on the
measurement host WITHOUT real bioinformatics tools. The harness materializes
a `stubbin/` directory prepended to `PATH` (rule shells receive `PATH` via
the engine's allowlist) whose scripts (`samtools`, `gatk`, `bcftools`,
`bwa`, `vep`, `tabix`, `featureCounts`, …) exit 0, print plausible stdout,
and CREATE every file a real invocation would write — required because the
engine validates declared outputs post-rule. Detection is unaffected: the
TYPE-*/SCI-* checks pattern-match the workflow TOML text and command
strings, not the binaries.

Infrastructure faults use a `simtool` fault simulator whose failure is
PARAMETERIZED by a declared `[config]` key (e.g. `simtool memhog
--need-mb 8192 --have-mb {config.mem_mb}`): the seeded allocation (2048)
is below the workload's stated requirement (8192), so the rule fails with
the exact exit code / stderr the diagnostics engine classifies (137 OOM,
152 SIGXCPU, ENOSPC), and a repair that raises the allocation genuinely
flips the rerun to success. The subcommand names deliberately avoid the
diagnostic code tokens so stage-1 static detection stays engine-grounded
(infrastructure faults are runtime-only and correctly measure
`static_detected = false` there; the gate checks their runtime attribution
instead).

### What the measured counts mean — and what they do NOT

- `executability_verified` proves each case ships a reference repair that
  runs to success with stubs. It says nothing about whether the ENGINE's
  own recovery produced that repair.
- `repair_applied` / `repair_verified` are evidence-traceable (narration
  prefix and/or checkpoint field, recorded per case in `applied_evidence`).
- `workflow_success_on_rerun` is judged by rerun EXIT STATUS only — repair
  quality is NOT measured for biological correctness (stubs, not real
  tools, produce the outputs). A rerun that "succeeds" with a scientifically
  wrong patch still counts; this is a mechanical fix-and-rerun measure.
- Class limits are measured honestly: BioTypes faults abort at the type
  admission gate BEFORE any rule executes, and the rule-failure AI recovery
  path never engages for them; SCI preflight findings are advisory
  (warn, never abort), so the seeded workflow executes successfully and
  there is no failure for recovery to repair. The per-case
  `repair_stage_why` records exactly this.

### Usage

```bash
python3 eval/frontier/fault_injection.py --binary target/release/oxo-flow
python3 eval/frontier/fault_injection.py --skip-repair        # stages 1-3 only
python3 eval/frontier/fault_injection.py --out-json report.json
```

Raw per-case logs (seeded/patched/repaired workflows, lint JSON, fault-run
and rerun output, checkpoint) land in
`eval/frontier/results/fault_repair_logs/<fault_id>/` (gitignored); every
record references them, so every measured number traces to its evidence.
The exit gate fails on: a static-detection regression for the static fault
classes, a runtime-attribution regression for the infrastructure class, or
any case whose reference repair does not execute to success.

Because that results tree is gitignored, a campaign whose numbers are cited
must copy its raw logs (sanitized) into `docs/superpowers/audits/data/`.
The 2026-11-29 13-case regeneration is committed at
`docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`
(curated per-case summary + totals),
`docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.live_summary.json`
(sanitized raw harness `--out-json`), and
`docs/superpowers/audits/data/applied-repair-campaign-2026-11-29/<fault_id>/`
(sanitized per-case logs). The curated summary is produced from the raw
out-json by `eval/frontier/curate_repair_evidence.py`; run it with
`--summary <results>/live_summary.json --logs-dir <results>` to regenerate
the committed layout. `lint.json` is the harness's `lint --json` stdout (a
leading JSON object) followed by the human-readable stderr summary;
`workflow_ai.oxoflow` and its `.post_run` sibling are post-repair captures,
while `seeded_workflow.oxoflow` is the pre-repair seed. The provider-free
`eval/frontier/test_repair_campaign_evidence.py` recomputes every detection
and repair count from these logs with the harness's own `assess_case` /
`assess_repair_stages`, checks the executability exit and check output, and
rejects operator paths — without calling a provider.
