# Pre-registration — governed three-arm AI-synthesis ablation on intent set v2 (issue #1445, L3a)

**Status: FROZEN before the first v2 campaign generation.** This is a
research-harness pre-registration, not an independent reviewer sign-off,
not a governed Gate-3 pass, and not a confirmatory or publication claim.
PR-05 remains pending. No AI/provider call was made while preparing this
note; the campaign's provider calls are recorded in §15, and **the v2
campaign has been executed (attempt 4,
2026-11-29/30); §15 records all attempts, the outage, and the analyzed
dataset**. The 2026-11-28
campaign's results remain a v1 development-set execution. The L3b
re-freeze (fixture `forbids`, cumulative judging layers, negative-control
corpus) happened before any v2 cell; §12 records the superseded pins.

- **Freeze date:** 2026-11-29 (Asia/Shanghai)
- **Epic:** [#1445](https://github.com/Traitome/oxo-flow/issues/1445) L3a
- **Intent fixture:** `eval/frontier/intents-v2.json` (v2)
- **Harness:** `eval/frontier/run_eval.py`
- **Analysis instrument:** `eval/frontier/statistical_report.py`
- **Contract test:** `eval/frontier/test_intents_contract.py`

## 1. Question and relationship to prior work

The 2026-11-28 governed execution used the 36-intent v1 fixture and the
historical all-36 reporting convention (vague cells counted in their base
tiers and paired tests). An independent post-hoc audit found 1 FLAWED,
10 AMBIGUOUS, 6 GATE-UNFAIR, and 1 DUPLICATE intent. Intent set v2 corrects
those findings: the bisulfite method is fixed (`wgbs-bismark`), the
ambiguous prompts name the method/parameter specifics that change the
correct pipeline, `requires` is aligned with the intent text, package vs
executable spellings are normalized, and `chipseq-broad` is differentiated
from `chipseq-macs2`. See `eval/frontier/README.md` and
`docs/superpowers/audits/data/ai-synthesis-ablation-governed-2026-11-28-intent-audit.md`.

The frozen questions are:

1. Do all three arms actually execute their distinct code paths on the
   measured binary (Arm C passes `--ai-contract-feedback`)?
2. What is the paired success difference between the arms on the v2
   specified-intent population under the frozen provider, model, seeds,
   order, and deterministic gates?
3. Does the v2 vague-exclusion contract (primary over specified intents;
   vague reported separately; labeled all-cells sensitivity) change the
   reported estimand compared with the v1 all-36 convention? Both the
   primary and the labeled sensitivity are reported.

The intents are **NOT held out**. V2 is a corrected development set
derived from the same corpus; this campaign is a pre-registered execution
on that development set, not an out-of-sample or confirmatory campaign.
No leakage-controlled or publication claim is made.

## 2. Arms and exact toggles

| Arm | Harness variant | Path | Exact generation command |
| :--- | :--- | :--- | :--- |
| A `unconstrained` | `unconstrained` | Direct single-shot LLM call with the bare 7-rule system prompt (`NAIVE_SYSTEM`, unchanged) | protocol-native HTTP call; OpenAI chat-completions when the resolved provider is OpenAI-compatible |
| B `syntax-only` | `syntax-only` | `oxo-flow template --ai` (PipelineGenAgent + tools + syntax/structural feedback) | `[binary, "template", "--ai", "<intent>", "-o", "<run_dir>/", "--no-color"]` |
| C `full-contract` | `full-contract` | Same `template --ai` path plus the engine contract-feedback loop | Arm B argv **plus** `--ai-contract-feedback` |

Frozen invariants:

- `--profile compact` for every arm. `--profile full` is the Scientist
  Team product axis, **not** Arm C.
- `--ai-attempts 1` (the default) and no `--ai-max-retries` override; the
  binary's shipped default tool-loop budget applies.
- The only Arm B/Arm C difference is the `--ai-contract-feedback` flag;
  `test_statistical_report.py` and `test_run_eval_provider.py` pin this by
  argv equality.
- Each engine run writes `argv.json` beside its artifacts, so the
  executed toggle is direct evidence, never a label.

## 3. Intent set, hash pinning, and judging

- **Fixture:** `eval/frontier/intents-v2.json`, SHA-256
  `11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2`.
  The campaign command selects it with `--intents-version v2` (the default)
  or `--intents <path>`. Before the first cell the operator MUST verify the
  SHA-256 against this note; after the run, the campaign `results.json` must
  record the same `intents_sha256`. A mismatch aborts the campaign (do not
  silently use a different fixture).
- **Harness hashes at the L3c re-freeze (§13):**
  - `eval/frontier/run_eval.py`
    `de71c53bef73e2a83ab59d0d73efd9efe33f229cef94069ef03a22759eae7a39`
  - `eval/frontier/statistical_report.py`
    `52028fb59dc1cdd7c8cc4c4209782b2d5928330c82b5a4758bd910126ed077b4`
    (L3d analysis-instrument re-freeze, including its delta review; the
    L3c pin `eb816116…` is superseded pre-analysis — see §14)
  - `eval/frontier/test_intents_contract.py`
    `d691aab16693941021f66297cd460d938b6a93c49c3c433cb61220deee661906`
    (post-execution update: the pre-campaign status assertion was replaced
    by the execution-record assertion; the fixture/harness/judge bytes are
    unchanged — see §15)
  - `eval/frontier/test_negative_controls.py`
    `b6d2de48050d4723422d325cda694997c9a34e74e8fc88620d7181ef7afd976d`
    (provider-free judge controls; pinned because it re-verifies the
    fixture's `forbids` contract and the negative-control verdicts)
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
    is named (the narrow wrong-method guard; only `wgbs-bismark` declares
    `bwa`, the audit's single FLAWED wrong method).

  The **primary success outcome is layer (c)**; the campaign reports (a),
  (b), and (c) per arm and isolates the cells whose verdict changes only
  because of the guard. The guard is fail-closed textual presence over the
  whole artifact (a comment or `echo` naming the forbidden tool fails the
  cell), boundary-aware (the legitimate bisulfite aligners `bwameth` and
  the documented package spelling `bwa-meth`/`bwa meth` do not match
  `bwa`), and it is not a scientific judge. The require/forbid overlap check
  uses the same boundary matcher (so `forbids: [bwa]` conflicts with
  `requires: [bwa-mem2]`). There is no LLM judge. None of the layers
  certifies biological, methodological, or execution correctness.
- Structured gate output (`.json`/`.err`) is retained per cell.
- **Negative controls (provider-free):**
  `eval/frontier/negative_controls/` ships hand-written gate-passing
  workflows with pinned layer verdicts — the invalid BWA→Bismark WGBS
  counterexample (passes a/b, fails c), a wrong-aligner RNA-seq control
  (fails b), the shell-only skeleton that passes every layer (the residual
  blind spot), a correct Bismark/Bowtie2 WGBS control, and a legitimate
  `bwa-meth`/`bwameth.py` alternative (with a real conda package spec) that
  must not trip the guard. They make no provider call.
- **Negative-control corpus hashes at re-freeze (SHA-256):** the oracle
  `negative_controls.json` pins every fixture and the gate evidence; this
  note pins the oracle and the pinning test.
  - `negative_controls/negative_controls.json`
    `cceaf1fb643d13877be0666489a3231cdf6f3b30aa1c77d9bb75003fd8a0e816`
  - `negative_controls/gate_evidence.json`
    `4e119fe6ea8f9fb5362d74fee49b9734831b85df32d5f6e7311466ffa7a8bcd0`
  - `negative_controls/rnaseq_bowtie2.oxoflow`
    `54a499e68ec934a6a085b9c3949540c3cea541ee1f437359664dc42033a81f6b`
  - `negative_controls/shell_only_skeleton.oxoflow`
    `6e3c2c773bec7b7c7ecb5d254e57a1b60f20539e626006820e19d7ecfa62661c`
  - `negative_controls/wgbs_bismark_correct.oxoflow`
    `94a39c295a4655e72bb2a2bd410f71ff4fb79ed91dcb15065993c39ff6202203`
  - `negative_controls/wgbs_bwa_bismark.oxoflow`
    `3cb04158c27503eb87cf326774eb5a79c19b1b96dbccc16da82b6910df40f4d3`
  - `negative_controls/wgbs_bwameth_methyldackel.oxoflow`
    `1bb91e02eedffacb53330370c91c262285ce142d84db3fd8b716e14312cbb7b6`

## 4. Provider, model, temperature, and stability plan

- **Credential source:** `--creds-from config` — the operator's
  `~/.oxo-flow/ai_config.json` (an OpenAI-compatible endpoint). The
  endpoint host, URL, and API key are never printed or committed. The
  campaign environment exports only non-secret budget variables.
- **Model:** the operator-configured alias. The backend version is opaque
  and is a frozen limitation. Each run records the endpoint-reported
  `reported_model`; a different reported identity is recorded, never
  substituted. A mid-campaign change in `reported_model` is reported, not
  normalized away.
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
  harness `--timeout 900 --sleep 1`. These are the 2026-11-28 values; a
  pre-data amendment is permitted only if the protocol pilot shows a hard
  provider constraint (see §10).
- **Provider stability and run order:** the campaign runs cells in the
  deterministic **interleaved** order (`--order interleaved`:
  model → intent → seed → arm), so each intent's three arms are adjacent
  and a provider outage cannot remove one arm's contiguous tail. A
  pre-campaign liveness probe (not an intent) is allowed; no intent may be
  generated before the freeze is verified. The exact cell plan is recorded
  as `cell_plan_sha256` in `results.json`.
- **Transport failures remain failures.** A zero-token
  transport/timeout/HTTP failure is an intention-to-treat failure in the
  primary. The harness now records per-cell `started_at`/`finished_at`;
  the session archive carries the provider cause. If a contiguous
  transport outage makes the campaign uninterpretable, the operator stops,
  records the incident, and restarts **from scratch into a fresh results
  directory** after recovery. Partial datasets are never combined.

## 5. Seeds, run order, and size

- **Seeds 1, 2, 3** (`--seeds 3`): every `(intent, arm, seed)` cell is
  attempted exactly once.
- **Primary N:** 33 specified intents × 3 seeds = **99 cells per arm**
  (297 total). Vague descriptive cells: 3 × 3 = 9 per arm. All cells:
  36 × 3 = 108 per arm (324 total), reported only as the labeled
  sensitivity.
- **Run order:** deterministic interleaved (`--order interleaved`), no
  randomization. `results.json` records `run_order` and
  `cell_plan_sha256`.
- **One host, one process, one provider.** No parallel campaign
  processes.

## 6. Exclusions, stopping, and missing data

- **Primary analysis is intention-to-treat over all attempted specified
  cells.** A cell that fails to produce a workflow because of provider
  transport/auth/timeout is a **failure** in the primary; it is never
  silently dropped.
- **Per-protocol sensitivity** (secondary) excludes a cell only when it
  is mechanically classified as an infrastructure failure:
  `generated = false`, `input_tokens = 0`, `output_tokens = 0`, and the
  recorded error is a transport/timeout/HTTP-status string. Content
  failures (no extractable TOML, gate failures, fidelity misses) are never
  excluded.
- **Vague cells never enter the primary.** They are reported on their own
  descriptive row; the all-cells view is a labeled sensitivity.
- **No imputation.** No cell-level rerun is added to the primary dataset.
  If the campaign process is interrupted, it is restarted from scratch
  into a fresh results directory; partial datasets are never combined.
  Both attempts are recorded.
- **BLOCKED rule:** if no working provider/credentials exist (no
  successful generation in the pilot), the campaign stops and reports the
  exact error; no result is fabricated.
- No early stopping: all 324 cells are attempted regardless of interim
  results.

## 7. Outcomes and paired analysis

- **Primary outcome:** per-arm pass@1 over the 33 specified intents,
  N = 99 cells per arm, judged at layer (c) (gates + fidelity + method
  guard). The cumulative decomposition — layer (a), (b), and (c) pass
  counts per arm plus the guard-only blocks — is reported alongside it.
- **Primary paired test:** exact two-sided McNemar (binomial sign test,
  p = 0.5) on matched `(intent, seed)` cells for **Arm B vs Arm C**, at
  alpha = 0.05, with Holm step-down correction over the fixed
  three-contrast family {B vs A, C vs B, C vs A}. The exact p-value is the
  pre-registered test; the asymptotic continuity-corrected Edwards
  chi-square is reported as a sensitivity for continuity.
- **Secondary analyses:** A vs B and A vs C within the same Holm family;
  per-tier descriptive pass rates over specified intents; vague-only
  descriptive pass counts; the labeled all-cells sensitivity (repeating
  the same analysis with vague included); the cumulative success
  decomposition (a)/(b)/(c) per arm with the guard-only blocks; marginal
  95% percentile bootstrap CIs (2000 resamples); and a **seed-clustered
  intent-level sensitivity** that collapses each specified intent to one
  outcome (`all` seeds pass / `any` seed passes / `majority` pass) and
  repeats the exact test at N = 33.
- **Direction:** two-sided. The prior run suggested C below B, but this
  campaign can support either direction or no difference; no directional
  hypothesis is privileged.
- **Reporting rule:** every arm and every contrast is reported regardless
  of direction, with N, seeds, provider/model, order, exclusions, and
  limitations. No POSITIVE/NEGATIVE publication decision and no
  peer-review claim are made.

## 8. Commands and data handling

Frozen campaign command (run from the repository root, after building the
pinned binary and verifying the fixture hash):

```bash
export OXO_FLOW_AI_MAX_TOKENS=16384
export OXO_FLOW_AI_TIMEOUT_SECS=600
python3 eval/frontier/run_eval.py \
  --intents-version v2 \
  --order interleaved \
  --creds-from config \
  --arm-a-protocol auto \
  --variants unconstrained,syntax-only,full-contract \
  --seeds 3 \
  --binary "$PWD/target/debug/oxo-flow" \
  --timeout 900 --sleep 1 \
  --campaign-note "intent v2 pre-registered execution #1445; specified-intent primary; not held out; R=3; interleaved" \
  --out eval/frontier/results/governed-v2-<stamp>
```

Analysis command (same frozen instrument):

```bash
python3 eval/frontier/statistical_report.py \
  --results-dir eval/frontier/results/governed-v2-<stamp> \
  --out-json docs/superpowers/audits/data/ai-synthesis-ablation-v2-<stamp>-stats.json \
  --out-md docs/superpowers/audits/data/ai-synthesis-ablation-v2-<stamp>-stats.md
```

- Raw artifacts (per-cell `workflow.oxoflow`, gate JSON/stderr,
  `cli.log`, `session.json`, `argv.json`, `result.json`; campaign
  `results.json` + `report.md`) live under `eval/frontier/results/`
  (gitignored).
- Committed evidence: a **sanitized** results manifest (absolute paths
  stripped, `binary` normalized to repo-relative, no API key/endpoint/
  proxy host) plus a compact per-cell manifest (generated-workflow
  SHA-256, gate exits, tokens, cost, wall time, error, provider,
  requested/reported model, argv, `started_at`/`finished_at`) under
  `docs/superpowers/audits/data/`.
- `results.json` must record `intents_version = "v2"`, the frozen
  `intents_sha256`, `binary_sha256`, `harness_sha256`, `run_order`,
  and `cell_plan_sha256`.

## 9. Pilot (protocol check, not primary data)

After this note is committed, a **1-intent × 3-arm pilot** runs on
`qc-fastp-multiqc` into a separate results directory. It verifies that
Arm A receives content, Arms B/C execute and archive sessions, Arm C
carries `--ai-contract-feedback`, and the loaded fixture hash equals the
freeze value. The pilot is **excluded from the primary dataset** and is
reported only as a protocol check.

## 10. Amendments

- A **pre-data amendment** is permitted only if the protocol check
  reveals a hard provider constraint (for example, the alias cannot
  produce content at the frozen budget). The amendment records the exact
  failure, changes only the affected frozen parameter, and is made before
  any primary cell; outcome exposure is none. Any such amendment makes
  the affected analysis exploratory if outcomes were already seen.
- Any post-data change makes the affected analysis **exploratory**; it
  cannot be presented as pre-registered.
- No independent sign-off is claimed. This campaign is not the governed
  Gate-3 pass and does not resolve the #1163–#1166 pre-registration gaps.

## 11. Freeze record

| Item | Frozen value |
| :--- | :--- |
| Freeze date | 2026-11-29 (L3d analysis-instrument re-freeze; see §14) |
| Intent fixture | `eval/frontier/intents-v2.json` |
| Intent fixture SHA-256 | `11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2` |
| Harness SHA-256 | `de71c53bef73e2a83ab59d0d73efd9efe33f229cef94069ef03a22759eae7a39` |
| Analysis SHA-256 | `52028fb59dc1cdd7c8cc4c4209782b2d5928330c82b5a4758bd910126ed077b4` |
| Judge layers | (a) gates; (b) + fidelity; (c) + method guard (primary) |
| Method guard | Optional `forbids`; only `wgbs-bismark` → `bwa`; documented `bwa-meth` compound exception |
| Negative controls | `eval/frontier/negative_controls/` (provider-free; per-file hashes in §3) |
| Negative-control oracle SHA-256 | `cceaf1fb643d13877be0666489a3231cdf6f3b30aa1c77d9bb75003fd8a0e816` |
| Arms | A `unconstrained`, B `syntax-only`, C `full-contract` |
| Toggle | Arm C alone passes `--ai-contract-feedback` |
| Seeds | 1, 2, 3 |
| Run order | `--order interleaved` (model → intent → seed → arm) |
| Cells | 33 specified × 3 seeds × 3 arms = 297 primary; 9 vague cells/arm descriptive; 324 total |
| Primary test | Exact two-sided McNemar, B vs C, Holm over 3 contrasts, alpha 0.05 |
| Primary population | Specified intents only (vague excluded) |
| Vague handling | Descriptive only + labeled all-cells sensitivity |
| Provider | operator `~/.oxo-flow/ai_config.json`, OpenAI-compatible, alias opaque |
| Temperature | A = 0.0; B/C = provider default (unpinned) |
| Exclusions | primary ITT; per-protocol infrastructure sensitivity only |

Signed: campaign maintainer (single operator). Independent review: **not
available / not claimed**.

## 12. Re-freeze record (L3b, 2026-11-29)

The L3a freeze pinned fixture SHA-256
`b6a54b90a3047c96d5bf683d2e4054cc721c7d63caf839cd72cd842d657f55f8`,
harness `119fd50334c7c861acd36615f1676ee22a1d3e910f9b807667cee0a31846af56`,
and analysis `b3c01b9d6ad7200f9930f22b80ef9e77a9fa8c2934754ebd2cfa6b343b22cf11`.
L3b of #1445 made the judge's semantics explicit and added the narrow
per-intent method guard before any v2 generation:

- `intents-v2.json` gained the optional `forbids` contract and one
  declaration (`wgbs-bismark` forbids `bwa`), plus the fixture-level
  `judging` description. No intent text, `requires` list, tier, domain, or
  id changed.
- `run_eval.py` gained `forbidden_methods_present` / `judge_workflow`,
  records `method_forbidden` / `method_guard_pass`, writes the cumulative
  decomposition into `report.md`, and records the guard's declared scope in
  `results.json`.
- `statistical_report.py` reports the (a)/(b)/(c) decomposition per arm and
  labels legacy rows without a guard verdict as judge v1.
- The provider-free negative-control corpus was added under
  `eval/frontier/negative_controls/`; its oracle
  (`negative_controls.json`, SHA-256
  `cceaf1fb643d13877be0666489a3231cdf6f3b30aa1c77d9bb75003fd8a0e816`),
  fixtures, and gate evidence are SHA-256-pinned in §3, and the oracle is
  also pinned by this note's copy of that digest.
- A post-review L3b revision (same pre-data window) added the documented
  `bwa-meth` compound exception so the legitimate bisulfite aligner's
  package spelling is not read as `bwa`, made the require/forbid overlap
  check use the guard's boundary matcher (so `forbids: [bwa]` conflicts
  with `requires: [bwa-mem2]`), and re-froze the fixture/harness pins
  above.

This re-freeze is **pre-data**: no v2 campaign cell has been generated, no
provider call was made for this work, and no outcome was observed. The new
pins are listed in §3 and §11. The prior L3a pins are superseded; the v1
fixture and the 2026-11-28 artifacts are untouched. PR-05 remains pending;
none of this is confirmatory or publication-ready.

## 13. Re-freeze record (L3c, 2026-11-29; pre-data)

L3c of #1445 changed the Arm C implementation and one harness docstring
before any v2 generation. This record keeps the frozen instrument honest;
it does not re-score the 2026-11-28 v1 campaign.

- **Harness change.** `eval/frontier/run_eval.py` changed in its module
  docstring only (the Arm C description now names the blocking-findings
  policy). There is no logic, argument, order, judge, or output-schema
  change. The final file SHA-256 after this re-freeze is
  `de71c53bef73e2a83ab59d0d73efd9efe33f229cef94069ef03a22759eae7a39`,
  matching §3 and §11. The prior L3b harness pin
  `72eb2a762b8d249d4ea15ef705d373a969cc4f93d01fcf0e73dd58462f65aab1`
  is superseded.
- **Arm C implementation change.** `--ai-contract-feedback` now feeds back
  only blocking findings, at the shared `contract_feedback_errors` entry
  point:
  - BioTypes: every code for which
    `oxo_flow_core::types::is_advisory_type_code` is false (so
    `TYPE-001`..`TYPE-007`, `TYPE-UNKNOWN`, and `TYPE-INSPECT` are kept;
    `TYPE-008`/`TYPE-009`/`TYPE-010` are dropped).
  - Scientific preflight: every `SCI-*` finding except the six codes in
    `oxo_flow_core::scientific_catalog::ADVISORY_SCI_CODES`
    (`SCI-AGG-RACE`, `SCI-MULTI-TENANT-PORT-COLLISION`,
    `SCI-PIPE-FAIL-DISABLED`, `SCI-SORT-THREADS-MEM-PRODUCT`,
    `SCI-TMPDIR-NOT-SCRATCH`, `SCI-ZERO-BYTE-COMPLETION`).
  - Deep check: only `Severity::Error` findings (`D001`); `D002`–`D006`
    warnings, including D003/D004, are dropped.
  Arm B and the product default are unchanged. This is a bug fix to the
  Arm C toggle, not a change to any arm's generation path or to the
  success judges (a)/(b)/(c).
- **Data status.** No v2 campaign cell was generated and no intent
  generation occurred for this work. One §4 pre-campaign liveness probe
  (not an intent) was executed on 2026-11-29 after the freeze and before
  any campaign cell: HTTP 200. The probe is not part of any dataset, and
  its endpoint/key are not recorded here. No outcome was observed.
- **Ratification.** §12's L3b pins remain the historical record of that
  re-freeze. §3 and §11 now carry the L3c harness hash above. This
  re-freeze is pre-data; PR-05 remains pending and nothing here is
  confirmatory or publication-ready.

## 14. Re-freeze record (L3d analysis instrument, 2026-11-29; pre-analysis)

L3d of #1445 corrects the analysis instrument so the code matches the frozen
text above. This is **pre-analysis**: no v2 cell has been analyzed, no
outcome was inspected to choose a correction, and the data-collection
instrument is unchanged. The prior analysis pin
`eb8161169128744ad78d467177b0ec492facede2fe2b227338e62a0ef5993fa5` is
superseded. The new final SHA-256 of
`eval/frontier/statistical_report.py` is
`52028fb59dc1cdd7c8cc4c4209782b2d5928330c82b5a4758bd910126ed077b4`.

What changed, and why it is a correction rather than a redesign:

- **Primary verdict on every surface (§7).** Console, JSON, and Markdown now
  report the exact two-sided McNemar with Holm step-down as the primary
  verdict, naming Arm B vs Arm C as the pre-registered primary contrast. The
  continuity-corrected Edwards chi-square with Holm is reported only under
  an explicit asymptotic-sensitivity label. The generic JSON keys
  `significant`/`p_value_holm` name the exact family; the Edwards family is
  `p_value_chi2`/`p_value_holm_chi2`/`significant_chi2_sensitivity`, and no
  generic `p_value` key exists. `primary_test` and `primary_contrast` are
  recorded in the artifacts.
- **Per-protocol sensitivity implemented in the frozen instrument (§6).**
  `statistical_report.py` now classifies infrastructure failures as
  `generated = false`, `input_tokens = 0`, `output_tokens = 0`, and a
  transport/timeout/HTTP-status error string; content failures are never
  excluded. Vague cells stay excluded. The paired exact analysis drops a
  `(model, intent, seed)` pair when either arm's cell is infrastructure,
  reports the per-arm excluded cells and per-contrast dropped counts, and is
  labeled a secondary sensitivity. This removes reliance on the unpinned
  `mechanism_analysis.py`.
- **Planned-N and provenance guard (§5, §7, §8).** A v2 dataset must match the
  frozen plan: the recorded `intents_sha256` must equal the `intents-v2.json`
  fixture hash, seeds must be 1–3, the intent set must be 33 specified + 3
  vague, order must be `interleaved`, and there must be one provider/model
  unless a multi-model plan is explicitly labeled. Missing or extra planned
  cells fail closed (never silently shrink N), and multiple `results.json`
  files are refused (partial datasets are never combined). The artifacts now
  carry the campaign stamp, provider, model, seeds, order, intent/harness/
  binary/cell-plan hashes, planned and actual N, exclusions, and limitations.
- **Primary pass is layer (c) (§7).** Pass is derived from gates ∧ fidelity ∧
  method guard for every cell; the recorded `success` field stays visible and
  any disagreement is flagged, with layer (c) supplying the primary.
- **Bootstrap unit and sensitivity (§7).** The percentile bootstrap's unit
  (cells), resample count, and RNG seed are recorded and stated. An
  intent-cluster bootstrap (resampling `(model, intent)` clusters, keeping
  all seeds) is a labeled sensitivity. `--bootstrap-rounds 0` skips with a
  note; a validated campaign refuses any other non-2000 resample count.
- **Per-tier descriptive pass rates over specified intents** are emitted in
  the JSON and Markdown artifacts (§7 secondary analyses).
- **Tests** now pin the corrected wiring: an exact-significant /
  Edwards-not-significant dataset is asserted on the console, JSON, and
  Markdown surfaces; the exact-Holm family wired to Edwards p, an
  Edwards-based Markdown verdict, an all/any/majority collapse bug, a loader
  that drops zero-token non-generated cells, a cell- rather than cluster-unit
  bootstrap, missing planned cells, a recorded-`success`-over-layer-(c)
  primary, and each clause of the §6 predicate all fail the suite.

**Delta-review corrections (same pre-analysis window).** The first L3d
revision rejected the harness's own recorded hash format: `run_eval.py`
writes all four provenance hashes as `sha256:<hex>`, while the guard required
bare 64-hex. The guard now accepts and normalizes an optional `sha256:`
prefix, and the strict-plan test fixture is built through the harness's own
`sha256_file` / `cell_plan_digest` helpers. The guard now also fails closed
unless the recorded execution is the frozen one — `profile = "compact"`,
`attempts = 1`, `max_retries = null`, `budget_env` exactly
`{OXO_FLOW_AI_TIMEOUT_SECS: "600", OXO_FLOW_AI_MAX_TOKENS: "16384"}` (no
context-token entry), `creds_source = "config"`, judge `version = "v2"` with
primary layer `gates_fidelity_method_guard`, and the resolved
`arm_a_protocol` equal to the plan's `auto` resolution (`openai` for a
non-`claude` provider) — and records all of them in the JSON, Markdown, and
console artifacts. The intent fixture hash is additionally checked against
the literal `11d4686e…`. The console primary-verdict test now pins the exact
`(SIGNIFICANT)` verdict and exact-Holm p (the previous substring assertion
also matched "NOT SIGNIFICANT"); the raw Edwards flag returned by
`mcnemar_test` is renamed `significant_chi2_raw`; per-protocol tests cover
either-arm drops, the vague-excluded primary population, and model-aware
grouping; plan-guard tests cover extra cells, missing vague cells, and a
missing judge verdict; the closed conservative predicate is documented; and
`mechanism_analysis.py` carries a deprecation note (docstring only, behavior
unchanged). These remain pre-analysis corrections: no v2 cell has been
analyzed and the data-collection instrument is unchanged.

**Delta-2 residual corrections (same pre-analysis window).** The second
delta review closed the remaining fail-open and test gaps:

- A **missing `max_retries` key** is no longer accepted as the frozen null:
  key presence is tracked separately from the value, so an absent record
  fails closed (the harness always writes the key explicitly as null).
- **Malformed provenance hashes** are pinned by unit and CLI exit-2 tests:
  `sha256:abc`, a 64-hex string with trailing junk, 63 hex, uppercase,
  a non-string, a leading space, an empty value, and a double
  `sha256:sha256:` prefix are all rejected. Normalization strips at most one
  prefix, at a single point (campaign load); `_require_hex64` accepts bare
  hex only.
- **Fixture drift** is tested by pointing the instrument at a one-byte-
  modified temporary fixture; the literal pin rejects it.
- The **Claude-provider Arm A resolution** (`auto` → `anthropic`) is tested
  and an always-`openai` implementation fails the suite.
- The **harness is pinned** to `de71c53b…`, and the recorded
  `cell_plan_sha256` is recomputed from the frozen fixture/model through
  `run_eval.planned_cells`/`cell_plan_digest`. A foreign harness or a mutated
  cell plan fails closed; the report records `cell_plan_verification`.
- **R7 (operational):** the guard requires exact budget equality, so any
  pre-data budget amendment under §4/§10 would require updating
  `FROZEN_BUDGET_ENV` and re-freezing this analysis hash. The campaign will
  be launched from a clean environment whose launcher explicitly unsets
  `OXO_FLOW_AI_CONTEXT_TOKENS` and then exports the frozen §8 values
  (`OXO_FLOW_AI_TIMEOUT_SECS=600`, `OXO_FLOW_AI_MAX_TOKENS=16384`); the §8
  command block's two exported values are unchanged. The coordinator is to
  confirm the pilot manifest records exactly that two-key budget before the
  first cell. These are still pre-analysis corrections; no v2 cell has been
  analyzed.

**Delta-3 review (same pre-analysis window).** The third scoped review found
no implementation defect; its items are test pinning and wording:

- The cell-plan recomputation is now exercised with non-`test-model`
  operator aliases (`DeepSeek`, `DeepSeek-X`) asserting
  `cell_plan_verification == "verified"`, plus a mismatched-model rejection;
  a hardcoded recompute model fails the suite.
- The Markdown "Cell plan verification" provenance row is asserted (removing
  it fails the suite).
- The malformed-hash matrix additionally rejects a non-`sha256:` prefix
  (`foo:<64hex>`); an any-prefix normalization fails the suite.
- The R7 wording now states precisely that the campaign launcher starts from
  a clean environment and explicitly unsets `OXO_FLOW_AI_CONTEXT_TOKENS`
  before exporting the frozen §8 values (the §8 command block itself is
  unchanged), and that the pilot manifest is to confirm that two-key budget.

These are test/wording-only: the instrument bytes are unchanged, so the
final analysis SHA-256 remains
`52028fb59dc1cdd7c8cc4c4209782b2d5928330c82b5a4758bd910126ed077b4`, and the
§3/§11 pins are unchanged. No v2 cell has been analyzed.

Unchanged: estimands, alpha = 0.05, seeds 1–3, the three arms and the Arm C
toggle, the judge layers (a)/(b)/(c), the vague-exclusion policy, the
negative-control corpus, and the data-collection harness. `run_eval.py`
remains `de71c53bef73e2a83ab59d0d73efd9efe33f229cef94069ef03a22759eae7a39`
and `intents-v2.json` remains
`11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2`; each
run records the binary hash it used. §3 and §11 now carry the new analysis
hash; §12 and §13 remain the historical records of the L3b and L3c
re-freezes. This re-freeze is pre-analysis; PR-05 remains pending and
nothing here is confirmatory or publication-ready.

## 15. Execution record (2026-11-29/30; not a re-freeze)

The v2 campaign has been executed. This section is a factual record; the
frozen design (§2–§7, §11) is unchanged.

- **Attempt 1 (macOS, stamp `20261129-091844`)**: aborted at 37/324 cells
  for a planned host migration; not analyzed, not combined.
- **Attempt 2 (tx-ubuntu, pilots `20261129-100717` and `20261129-101240`)**:
  the cloud host's path to the provider was intermittently
  unreachable/closed (TCP SYN timeouts and random zero-token resets; pilot
  1 lost Arm C, pilot 2 lost Arms A and B). No full campaign was started;
  the pilots are excluded from every dataset; the host was rejected. The
  pilot outputs remained on the rejected host and are not committed;
  this attempt is operator-recorded.
- **Attempt 3 (macOS, `20261129-193907`)**: aborted at 2/324 cells after an
  Arm A transport diagnosis; not analyzed, not combined.
- **Attempt 4 (macOS, `20261129-194255`)**: completed 324/324 cells
  (108 per arm), `2026-11-29T11:42:55Z` → `2026-11-30T05:01:02Z`. This is
  the only analyzed dataset. The frozen §8 command and budget were used;
  the binary was `9b5d5217…`, the harness `de71c53b…`, the fixture
  `11d4686e…`, and the analysis instrument `52028fb5…`. The run crossed
  the Monday 09:00–12:00 peak window by explicit operator authorization
  for this unattended execution.
- **Provider incident during attempt 4**: **50 zero-token cells overall**
  (A 19 / B 16 / C 15). A contiguous burst of **42** zero-token cells
  (A15/B13/C14) occurred `01:24:51–01:51:34Z` (09:24:51–09:51:34 CST)
  across five intents (`spatial-visium` 3/2/3, `single-cell-multiome`
  3/3/3, `metagenome-humann-pathways` 3/3/3,
  `longread-structural-variants` 3/2/3,
  `gatk-cohort-joint-genotyping` 3/3/2). The wider 01:00–01:51Z window
  also contains one `hic-cooler` B timeout at 01:05:33Z (a sixth intent).
  The five-intent slice contains one C-only pass (`gatk` seed 3) and one
  B-only pass (`longread` seed 1); they cancel in the paired difference,
  and the remaining pairs are concordant failures. The provider recovered
  and the run completed. The outage is handled by the pre-registered ITT
  and per-protocol treatments plus a clearly labeled post-hoc exclusion of
  the five affected intents.
- **Results (specified intents, layer (c))**: A 0/99, B 72/99, C 71/99;
  exact McNemar B vs C b=7, c=8, p=1.0 (Holm p=1.0). Per-protocol B vs C
  b=4, c=7, p=0.549. Post-hoc outage-excluded (28 intents): B 71/84,
  C 70/84, b=6, c=7, p=1.0. Full results and evidence:
  `docs/superpowers/audits/ai-synthesis-ablation-v2-20261129-194255.md`
  and the committed evidence files under
  `docs/superpowers/audits/data/`. The analysis instrument validated the
  frozen plan before analysis (fixture/harness/cell-plan hashes, seeds,
  order, provider/model, execution parameters, judge).
- **Post-execution contract-test update**: `eval/frontier/test_intents_contract.py`
  previously asserted the pre-campaign status ("no campaign has run"); after
  the execution it asserts the execution record instead. The contract test is
  not a measurement instrument (it does not touch the harness or the judge);
  its post-execution SHA-256 is
  `d691aab16693941021f66297cd460d938b6a93c49c3c433cb61220deee661906`, and
  §3 carries the current value. The fixture, harness, and analysis-instrument
  bytes are unchanged.
- **Status**: a pre-registered execution on the development set; NOT held
  out, NOT confirmatory, NOT publication-ready. PR-05 remains pending. No
  POSITIVE/NEGATIVE publication decision is claimed. The held-out
  multi-model campaign remains outstanding and is the L4 requirement.
