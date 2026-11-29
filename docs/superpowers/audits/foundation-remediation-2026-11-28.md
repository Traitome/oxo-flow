# Foundation remediation — measurement and benchmark audit synthesis (2026-11-28)

> **Status**: independent read-only audits of every measurement/comparison
> design in the repository, synthesized into the layered remediation tracked
> by [#1445](https://github.com/Traitome/oxo-flow/issues/1445). This document
> records the evidence baseline and the plan; it is not a claim that the
> remediation is complete. Each layer is implemented, tested (regression and
> negative controls), independently reviewed, and merged before the next
> layer starts. No layer is "done" without raw evidence and an honest
> residual list.

## 1. Scope and method

Two independent read-only audits (2026-11-28) covered:

- the research/measurement program: pre-registration governance (#1163–#1166),
  the AI synthesis ablation (#1395), fault-injection repair (#1164), import
  declared/execution equivalence (#1165/#1300/#1398), the BioType truth set,
  cross-architecture reproduction, gold set (#172), interpretation benchmark,
  claims gate, deployment/cloud campaigns;
- performance/benchmark designs: criterion micro-benchmarks, macro and
  comparative suites, `-j` suggestion, re-entry, resource ledger/accounting,
  `--acct` reconciliation, statistical/hardware harnesses, frontend frame
  budget, and user-facing performance numbers.

Both audits were produced by independent read-only agents on 2026-11-28
(repository at `550e2f64`; macOS host), under the controller's direction and
with the scope above. They re-ran the reproducible gates and recomputed the
headline statistics from committed evidence where possible. No files were
modified and no paid provider calls were made by the auditors.

## 2. Verdicts

### Research/measurement designs

| Layer / artifact | Verdict | Key evidence |
| :--- | :--- | :--- |
| PR-01…PR-06 governance protocol | **BROKEN (P0)** | `PR-05-reviewer-signoff.md` forbids confirmatory data before sign-off; `preregistration/README.md` and `AMENDMENTS.md` record #1163/#1166 as "confirmatory data" while PR-05 is PENDING |
| #1163 BioType governed truth set | WEAK | 0/83 FA, exact upper 4.3471% ≤ 0.05 is reproducible, but the author is the maintainer's delegated agent, 9/33 controls were pre-exposed, pilot-disjointness is a post-hoc judgment, and the 83 cases are clustered by TYPE/format while the CI assumes independence |
| #1166 cross-architecture governed campaign | WEAK | 24/24 artifacts identical; but 24 artifacts are pseudo-replicates of 2 workflows (workflow-level lower bound ≈ 0.158, class-level ≈ 0.631, both < τ = 0.80); the deterministic corpus has no subtle-difference positive control |
| AI synthesis three-arm ablation (#1395) | WEAK (baseline) | Prior operational run: A 0/36, B 28/36, C 18/36, one model/seed/proxy, no binary hash, raw workflows not committed; the governed campaign's reported counts (campaign-reported; the results artifact is pending in #1395) are B 92/108 vs C 49/108, with all 59 C failures being `template exited 1` |
| #1164 applied-repair campaign | WEAK | 6/13, 6/6 repairable, no CI, one run per case; raw logs are gitignored and the claims gate parses prose |
| #1165 import/execution equivalence | WEAK | Declared harness reproduces 8/0/19/0 over 27 fixtures, but the audit report headline is stale (4/14, 6/19); the execution triplet's as-run scripts/raw records are not preserved |
| Real-world import execution | WEAK (N = 2) | 2 matched, 0 drifted, 6 skipped with reasons; raw records committed; one tool family/one host |
| Gold set (`eval/`) | WEAK | 257 items hash-bound; reviewer is the owner (#172 open), `wf-004` passes vacuously, capture results not committed |
| `docs/claims.json` | WEAK | 17 claims/56 assertions pass, but they cover counts/maturity, not the FA CI, cross-arch, AI ablation, or import primary results; repair is present only as a prose-parsed headline with no CI/raw artifact |
| PostgreSQL ledger / two-instance campaign | SOUND (single host) | Live PG 16.15, N=16/32 exactly-one admission, non-vacuity faults, raw log, defects fixed |
| Kubernetes live / image render | SOUND (single cluster) | Real k3s, two VMs, raw transcripts, defects fixed |
| Tencent Batch live | WEAK | Named-env submit SUCCEED/poll/logs/cancel, single account/zone; no raw transcript, no shared-FS array |
| Cloud CLI static audit | SOUND (static only) | Vendor models/CLI sources compared; no live AWS/GCP and says so |
| userns/sandbox isolation (#1401) | SOUND (one host) | uid-1000 control-leak vs isolated denies, fail-closed, cancel teardown measured; raw key log committed |
| Scientific preflight catalog / metadata contracts | SOUND as regression harness | 51 rules with authority/fixtures; 18 metadata fixtures with exact tuples |
| Deployment/qualification docs | WEAK | Final 81/81 + 19/19 has no committed raw log; Tencent "blocked" line is stale |

### Performance/benchmark designs

| Design / claim | Verdict | Key evidence |
| :--- | :--- | :--- |
| Criterion regression tracking | OVERCLAIM | `make bench` only saves a baseline; no comparison, no CI step, baseline gitignored; `BENCHMARKS.md` inventory/counts inaccurate |
| `api_response_bench.rs` | BROKEN | Bench defines its own smaller response types; real fields missing; criterion reports a median (p50) but no p99, and the bench never asserts its stated 5 ms/50 ms goals |
| `diagnostics_bench.rs` | BROKEN | Reimplements a 17-pattern substring matcher, not the 31-pattern engine |
| Macro suite | WEAK | Debug binary by default, `--iterations 1`, no warm-up, no engine/git/binary identity, raw results gitignored |
| Comparative Nextflow/Snakemake | **BROKEN (P0)** | Snakemake runs reuse one output dir after hyperfine warm-up → measured runs are no-ops (~1.0 s startup); oxo-flow is dry-run while the others execute; reference numbers are 0.17.2 |
| `-j` suggestion | WEAK | One run per cell, old values hard-coded, no pinned old binary; unbounded control is a strength |
| Re-entry "283.3×" | OVERCLAIM | Cold executes 1609 rules, resume executes none; ratio scales with N (78.8× at N=50), N=1, debug binary; ROADMAP omits caveat |
| Range I/O staging | WEAK reproducibility | N=1, loopback, `rustfs:latest` (no digest), `os.urandom` object, raw JSON not committed; "resume" not byte-offset instrumented |
| Resource ledger core | SOUND design, **BROKEN edge cases (P0)** | Stale `resource_usage` after a pre-spawn failure; local CPU counts only the root process while RSS/I-O use the subtree; cost accrual inherits both |
| `--acct` reconciliation | WEAK/BROKEN | Prefers the batch row, but `MaxRSS` is only on step rows → memory reconciliation recorded as `skipped_metrics` (one side did not report), caused by the batch-row preference discarding step-row `MaxRSS`; retries are not attempt-matched |
| AI ablation statistics | WEAK/OVERCLAIM | Reports exact McNemar p = 0.0129 as primary; #1395 is not a PR-01 campaign, but the frozen method it adopts (PR-01 §0.5/§0.7) makes Edwards+Holm primary (p = 0.0162); A wall mean counts two null runs as 0 |
| Interpretation benchmark | WEAK | 12 single-run cells/provider, raw results gitignored; prompt already contains engine preflight findings |
| Statistical/hardware harnesses | WEAK | Missing token/cost becomes 0; zero denominators accepted; the hardware/projection harness has no declared baseline/control/paired analysis (the statistical report does implement paired McNemar+Holm) |
| Publication reports (cohort/hardware/statistical/SUS) | SOUND (labeling/gating only) | Explicit MODEL PROJECTION / SIMULATION ONLY / not-measurement labels; provenance and regen gates |
| User-facing unsourced numbers | OVERCLAIM | `cluster.md` 1.33× (commit message only), deploy-modes startup/memory table, README "fast/instant startup", GLM 145 s anecdote |

## 3. Cross-cutting findings

1. **Gate proxy validity is disclosed in the audits but leaks into user docs.**
   The three gates certify engine-acceptable structure, not scientific or
   execution correctness; fidelity is a lowercase substring check. The WGBS
   bwa-mem→Bismark counterexample (the committed basis is the intent text
   `eval/frontier/intents.json:213-219`, which already shows the fidelity
   blind spot; the campaign artifact is pending in #1395) demonstrates that a
   gate-passing workflow can be scientifically invalid.
2. **No campaign has an independent author or independent reanalysis.**
   PR-05 is PENDING for all four campaigns; engineering PR reviews are not
   scientific sign-off.
3. **Pseudo-replication is unaddressed.** #1166 treats 24 artifacts from 2
   workflows as independent; #1163 treats 83 author-generated, code-clustered
   cases as independent. The pre-registered units are protocol-valid, but the
   reports must show the clustering sensitivity and effective independent
   unit.
4. **The #1166 corpus is biased toward success.** Deterministic text/binary/
   gzip/float operations, one digest, no subtle-difference positive control.
5. **The AI ablation is operational, not attributable.** One model through a
   proxy that may alias the backing model; A vs B bundles prompt + tools + loop
   + feedback + temperature; only B vs C is a clean one-toggle comparison.
6. **Raw evidence retention is uneven.** Strong for #1163/#1166, import
   execution, PostgreSQL, Kubernetes, userns. Weak for repair (gitignored),
   AI ablation (no binary hash; raw workflows absent), interpretation,
   execution-equivalence as-run scripts, range I/O, re-entry, final deployment.
7. **The claims gate covers counts, not primary results.** Stale numbers
   survive in docs the gate does not read.
8. **No benchmark regression gate.** Criterion baselines are never compared;
   the comparative benchmark is invalid; macro is debug/single-run.
9. **Negative/inconclusive results are reported prominently** — a genuine
   strength to preserve.

## 4. Remediation layers (tracked in #1445)

Each layer: implement → regression/negative tests → raw evidence → independent
review → `make ci` (true exit status) → merge. The next layer does not start
until the current one is merged.

- **L0 Governance (P0)**: formalize PR-05 "governed pre-sign-off data
  collection" vs "confirmatory result"; relabel #1163/#1166 and all status
  ledgers. The amendment requires a dated `AMENDMENTS.md` entry and a
  `MANIFEST.sha256` recompute; no current gate verifies the six-artifact
  manifest. No confirmatory/publication vocabulary until sign-off.
- **L1 Measurement correctness (P0/P1)**: resource-ledger stale usage and CPU
  subtree accounting; `--acct` aggregation/attempt matching; comparative
  benchmark validity + raw JSON; criterion regression gate; real-type/real-
  engine API/diagnostics benches.
- **L2 Research evidence (P1)**: clustering/effective-unit sensitivities;
  #1166 positive control and broader corpus; biotype CI decision recomputation;
  claims registry for primary endpoints; raw evidence (repair, AI,
  interpretation, execution); re-entry/unsourced number corrections;
  non-vacuity modes.
- **L3 AI benchmark foundation**: intent v2 (FLAWED/AMBIGUOUS/GATE-UNFAIR/
  DUPLICATE, `requires`/text alignment, aliases, vague handling), judging
  semantics and negative controls, E017 `container`→`docker/singularity`
  suggestion, proprietary-tool knowledge, provider/binary identity and
  Edwards+Holm primary analysis.
- **L4 Arm C optimization and generalization**: diagnose C's `template exited
  1` failures from logs/session archives; one-variable-at-a-time matched-seed
  experiments on v2; held-out intents and multiple providers; report the
  reachable performance and reliability boundary honestly.
- **L5 Docs/claims and release readiness**: stale/unsourced numbers, cross-doc
  contradictions, final code/docs/performance/product audit. No tag is created
  by this epic; the release decision remains with the maintainer.

## 5. Acceptance

A layer is complete only when: regression and negative-control tests prove
the fix can fail; raw evidence is committed (sanitized, with binary/commit/
host/provider identity where applicable); an independent reviewer records
APPROVE; `make ci` passes with its true exit status; and the residual list is
updated. "Confirmatory" and "publication-ready" remain forbidden until PR-05
sign-off, regardless of a POSITIVE decision category.

## 6. L2b-2a raw-evidence closure (2026-11-29)

This section records post-audit work on two of the raw-evidence gaps
identified in §3 item 6 and §4 L2. It does not upgrade either verdict to
SOUND; the residual limits are listed.

- **Applied repair (#1164/#1278).** The original 13-case campaign's raw
  logs were **not recoverable** on the operator machine (only the
  2026-11-18 10-case tree survived; no `live_summary_1278.json` or 13-case
  per-case directory existed). The same 13-case corpus was therefore
  **re-run** on 2026-11-29 against main `3a9f62ed` with the committed
  harness, debug binary SHA-256
  `d9599d3232f5ad260aa80f3cd2e9b9522fd267416ca04436a23ec6045ef95955`
  (a package-scoped rebuild reproduced the hash), and the operator
  `openai`/`DeepSeek` endpoint. It reproduced the
  historical headline: 7/13 static detection, 10/13 attribution, 10/13
  proposal, 13/13 executability, 6/13 applied/verified/rerun, **6/6
  infrastructure class**, **0/4 admission-abort class**, and 3 advisory
  findings with no runtime fault. Sanitized per-case logs and a
  machine-readable summary are committed at
  [`data/applied-repair-campaign-2026-11-29.json`](data/applied-repair-campaign-2026-11-29.json)
  (raw logs in the sibling directory, the sanitized raw harness out-json at
  `...live_summary.json`, and the transformer at
  `eval/frontier/curate_repair_evidence.py`); `docs/claims.json` now reads
  that JSON (`json_fields`) instead of parsing `PILOT_FINDINGS.md` prose, and
  `eval/frontier/test_repair_campaign_evidence.py` recomputes every detection
  and repair count from the committed logs with the harness's own
  `assess_case` / `assess_repair_stages`, grounds executability in the stored
  exit and check output, and rejects operator paths. Residual: one run per
  case; one provider/model alias; synthetic faults with stub tools; no
  provider calls in CI. **Not** confirmatory.
- **Interpretation (`report --ai`).** The 2026-09-13 12-seed × 3-alias
  artifacts were recovered from the operator's gitignored results tree and
  committed, sanitized, with a machine-readable summary at
  [`data/interpretation-recovered-2026-09-13/`](data/interpretation-recovered-2026-09-13/).
  Re-scoring the committed prose reproduces all 36 hit/forbid verdicts
  (12/12 per alias); `eval/scripts/test_interpretation_evidence.py` gates
  it. Residual: single-run cells; aliases through one Anthropic-compatible
  gateway with no independent backing-model attestation; the endpoint and
  binary SHA-256 were not recorded at run time (reported version 0.18.1; the
  reported git SHA does not resolve to a commit in this repository); the
  dry-run prompt already carries engine preflight findings; not re-measured
  on the current engine. **Not** confirmatory.

## 7. L2b-2b as-run evidence closure (2026-11-29)

This section records post-audit work on the execution-equivalence
raw-evidence gap identified in §3 item 6 and §4 L2. It does not upgrade the
verdict to SOUND; the residual limits are listed.

- **As-run evidence.** The #1304 three-fixture triplet was re-run on
  `tx-ubuntu` with the repository reference pins (Nextflow 26.10.6 build
  15032, Snakemake 9.27.2; amendment 12), the pinned
  `python@sha256:5e2bdb1b…` container, oxo-flow commit `c7b51448` and a
  debug binary with SHA-256 `0a49130e…`. Both the report-only and the
  `--strict --require-executed` invocations exited 0 with matched 3 /
  drifted 0 / skipped 0; all 9 arm-runs and all 9 restart-into-cache probes
  executed, and the declared-output digests match the historical campaign
  (two truncated 2026-11-21 abbreviations are corrected in the report's
  §10.2). Raw per-run records, host identity, exact commands, and the as-run
  runner/wrapper/truth-table hashes are committed at
  [`data/execution-equivalence-2026-11-29/`](data/execution-equivalence-2026-11-29/);
  `scripts/execution_equivalence_evidence.py --check` and
  `eval/scripts/test_execution_evidence.py` re-derive the summary and fail on
  record/fixture/input drift.
- **Non-vacuity.** `--strict` fails only on drift, so an all-SKIPPED run
  used to exit 0. Both equivalence harnesses now have an explicit
  `--require-executed` mode that fails with exit 3 when no fixture executed
  (distinct from drift = 1), while the default report-only and `--strict`
  semantics are unchanged. Provider-free runner and wrapper tests cover
  all-SKIPPED + flag, executed/matched, and drift cases.
- **Residual.** N=3 POSIX-shell fixtures (no aligner/reference genome), one
  x86_64 host, one author, no independent sign-off (PR-05 pending); the host
  run is campaign evidence, not a CI gate; per-arm Nextflow `engine_version`
  records the banner rather than the build (campaign-level identity does
  record it); rusage peak RSS is a high-water mark. **Not** confirmatory and
  **not** a Gate-3 pass.

## 8. L2c performance-claim corrections (2026-11-29)

This section records post-audit work on the user-facing unsourced numbers and
non-vacuity wording identified in §3 item 6 / §4 L2. It does not upgrade any
performance verdict; the residual limits are listed.

- **Re-entry headline.** The cold/resume ratio (≈283× from the displayed
  seconds; 283.3× used the original unrounded timings) is no longer a
  headline. `ROADMAP.md` and
  [`reentry-2026-11.md`](reentry-2026-11.md) now report two metrics instead:
  a resume overhead of ≈0.37 ms per completed instance (0.59 s / 1609) and
  ≈166.36 s of cold execution work avoided, with the ratio explicitly
  labelled workload- and N-dependent (78.8× at N=50 for the same harness),
  N=1 per cell, debug binary, synthetic rules. The blockquote that split the
  N=50 table is fixed. Identity-set equality, no drops/duplicates, resume
  stability, and the crash matrix remain the load-bearing evidence. No new
  run was made.
- **Cluster `1.33×`.** The unsourced "1.33× makespan improvement on a real
  cluster" (75.1 vs 100.1 s) is removed from
  `docs/guide/src/commands/cluster.md`; the text now explains the mechanism,
  states that the gain is workload-dependent, and labels the single field
  trial as unverified with no committed benchmark artifact. The private
  dispatch comment in `crates/oxo-flow-cli/src/commands/cluster.rs` now
  describes the same expectation without a speedup figure. No data was
  invented.
- **Deployment startup/memory.** The `<0.1 s` / `~30 MB` / `~150 MB` table in
  `docs/guide/src/how-to/deploy-modes.md` is removed. The section now states
  qualitative expectations (native binary; startup dominated by
  initialization/bind/database; memory grows with workspace and database) and
  gives a reproducible measurement recipe (`date +%s%N` + `/api/health` +
  `ps` RSS; GNU `time -v` for peak RSS) with a point-observation caveat.
- **README absolute wording.** `README.md` no longer claims "fast/instant
  startup" or "minimal memory footprint"; it points at
  `crates/oxo-flow-core/benches/BENCHMARKS.md` and `benches/comparative/`
  (with their documented limits) and at the deployment measurement recipe.
  `docs/guide/src/index.md` was aligned.
- **GLM 145 s anecdote.** The 145 s GLM thinking-round figure in
  `commands/ai.md`, `reference/ai-cli.md`, `reference/architecture.md`, and
  `AGENTS.md` is labelled a single provider/host observation used to justify
  the 300 s default, not a benchmark; the accompanying 12–20 s non-thinking
  observation is labelled the same way.
- **Comparative benchmark claims.** `docs/claims.json` now derives the
  N=10/N=100/N=1000 comparative medians directly from the committed
  `benches/comparative/results/comparative-N*.json` and asserts that
  `benches/comparative/README.md` still states them in the tables and the
  oxo-flow growth sentence (`bench.comparative.n10|n100|n1000|growth`). The
  `json_fields` source gained a
  `select` capability (pick exactly one hyperfine result by its own command
  string) and a `value` subfield plus `s2`/`s3`/`ms0`/`ms1` unit formats, so
  an arm reorder or a re-run that changes a median fails `make claims-check`
  instead of silently aging the docs. The claim descriptions scope this to
  the table rows and the growth sentence; other derived prose (ratios,
  per-rule times, rounded restatements) is not asserted. Unit tests cover
  selection, zero/duplicate matches, non-array input, a missing value field,
  and each new format (`eval/scripts/test_claims_json_fields.py`). A
  companion `performance.no_unsourced_absolutes` claim rejects the removed
  wording, the bare `283.3×`/`1.33×` claims, and spaced/unspaced unit
  variants if they return to README, the guide index, deploy-modes,
  cluster.md, or ROADMAP.
- **Non-vacuity wording.** The execution-equivalence report now states at its
  harness description that `--strict` exits 0 on an all-SKIPPED run and
  points at the opt-in `--require-executed` gate (exit 3) added in §10.3; the
  import guide already documented both gates; the declared import-equivalence
  audit now cross-references the execution gate and notes its own harness
  fails hard on a missing binary; the real-world execution audit states that
  its non-vacuity comes from its recorded 2 executed / 2 matched, not from
  exit 0.
- **Residual.** No new measurement was added; the per-instance and
  avoided-work figures are arithmetic on previously reported wall times. The
  re-entry, cluster, deployment, and GLM observations remain single-host/
  field observations with no raw artifacts beyond the references cited; the
  comparative medians remain one host/session with the documented caveats in
  `benches/comparative/README.md`; PR-05 is still pending and no claim here is
  confirmatory.

## 9. L3b judging semantics and method guard (2026-11-29)

This section records the L3 "judging semantics and negative controls" work
from §4. It does not upgrade the #1395 verdict; the AI-ablation evidence is
unchanged and remains **not confirmatory**.

- **Semantics made explicit.** `eval/frontier/README.md` and the #1395
  report now decompose success into cumulative layers: (a) the three static
  gates, (b) gates + normalized named-tool fidelity, and (c) gates +
  fidelity + a narrow per-intent method guard. The docs state what each
  layer certifies (engine-acceptable structure; requested tool names appear;
  declared wrong methods absent) and what none of them certifies
  (scientific, methodological, or execution correctness), with the known
  blind spots: text presence, prose/comments counting, high gate
  correlation, non-strict lint, ambiguous intents, and guard coverage
  limited to declared intents. The 2026-11-28 numbers are labeled **judge
  v1** (gates + fidelity) and are not re-scored.
- **Narrow method guard.** Intent v2 gained an optional per-intent
  `forbids` list. Only the audit's single FLAWED case declares one:
  `wgbs-bismark` forbids `bwa`, because bwa-mem is not bisulfite-aware.
  The matcher reuses the fidelity tokenizer (boundary-aware,
  case/separator-tolerant) and expands the documented alias registry in
  both directions, fail-closed over the whole artifact. It does not splice
  `bwa` out of the legitimate bisulfite aligner `bwameth`, and it carries a
  documented compound exception so the package spelling `bwa-meth` /
  `bwa meth` is not read as the BWA aligner. The harness fails the cell on
  a forbidden name (`method_forbidden` / `method_guard_pass`) and reports
  it separately.
- **Decomposition.** `run_eval.py` writes layers (a)/(b)/(c) into
  `report.md`; `statistical_report.py` reports per-arm cumulative counts and
  isolates guard-only blocks, labeling legacy rows without a guard verdict.
  Tests cover cumulative aggregation, guard-only blocks, and the legacy
  fallback.
- **Provider-free negative controls.** `eval/frontier/negative_controls/`
  contains five hand-written, gate-passing workflows with pinned verdicts
  and committed gate evidence (re-run by the contract test when a binary is
  available). Verdicts: `wgbs_bwa_bismark` passes (a) and (b) and fails only
  (c) — the v1 counterexample, reproduced statically; `rnaseq_bowtie2`
  fails at (b) (missing the requested aligner); `shell_only_skeleton`
  passes **every** layer because its placeholder text names `fastqc` — the
  documented residual blind spot; `wgbs_bismark_correct` passes all layers
  (no false positive); `wgbs_bwameth_methyldackel` fails fidelity but not
  the guard (no over-constraint).
- **Re-freeze.** No AI/provider call was made. Intent v2 was re-frozen
  before any campaign cell: fixture
  `11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2`,
  harness `72eb2a762b8d249d4ea15ef705d373a969cc4f93d01fcf0e73dd58462f65aab1`,
  analysis `eb8161169128744ad78d467177b0ec492facede2fe2b227338e62a0ef5993fa5`.
  The pre-registration note's §12 records the superseded L3a pins.
- **Residual.** The judge remains a structural/text proxy: a shell-only
  skeleton that names tools passes it; the method guard encodes exactly one
  audit finding and cannot detect wrong methods for undeclared assays,
  flags, or parameters; gate correlation is unchanged; no v2 campaign has
  run; PR-05 remains pending and nothing here is confirmatory or
  publication-ready.

## 10. L3c contract-feedback, E017, and proprietary-tool knowledge (2026-11-29)

This section records the L3 product-defect fixes from §4. The historical
#1395 campaign data is **not re-scored**; no v2 cell or intent generation was
performed for this work; one §4 pre-campaign liveness probe was executed
(recorded in the v2 pre-registration §13). The AI-ablation verdict is
unchanged and remains **not confirmatory**.

- **Advisory findings no longer masquerade as hard contract feedback.**
  The Arm C toggle (`--ai-contract-feedback`) now builds its feedback at a
  single shared entry point, `contract_feedback_errors` in
  `crates/oxo-flow-cli/src/commands/ai_template.rs`, and retains only
  blocking findings: proven BioType violations (`TYPE-001`..`TYPE-007` and
  the non-advisory resolution codes), domain scientific-parameter `SCI-*`
  findings, and deep-check errors (`D001`). Dropped as advisory: deep-check
  warnings D002–D006 (including the D003 binary-not-in-PATH and D004
  reference-path-not-found findings that exhausted the round budget on 9
  gate-success cells), unverifiable-edge `TYPE-008`/`TYPE-009`/`TYPE-010`,
  and the six operational `SCI-*` advisories now enumerated once in
  `oxo_flow_core::scientific_catalog::ADVISORY_SCI_CODES`
  (`SCI-AGG-RACE`, `SCI-MULTI-TENANT-PORT-COLLISION`,
  `SCI-PIPE-FAIL-DISABLED`, `SCI-SORT-THREADS-MEM-PRODUCT`,
  `SCI-TMPDIR-NOT-SCRATCH`, `SCI-ZERO-BYTE-COMPLETION`). The filter is
  shared by the CLI validator through `generation_validation_errors`, so
  the tested acceptance policy is the one the loop runs. An advisory-only
  workflow now validates on the first round, so no advisory-only path can
  exhaust the correction budget; blocking findings still produce the
  existing terminal `Agent exceeded max rounds (N)` error and the CLI's
  visible correction-round-budget warning. Arm B (toggle off) semantics
  are unchanged.
- **E017 teaches the `container` replacement.** A `container` key inside a
  rule environment table — `[rules.environment]` or
  `environment = { container = ... }` — now gets a contextual E017 hint:
  `did you mean 'docker'? a container image is declared as environment =
  { docker = "image:tag" } or environment = { singularity =
  "docker://image:tag" }`. The hint is scoped to environment tables
  (`[rules.*.environment]`, inline `environment = { ... }`,
  `[defaults].environment`, `[[references]] #N.environment`, and
  `[env_groups.*]`); a `container` key anywhere else stays an ordinary
  unknown key with no blanket suggestion. Core unit tests and CLI
  `validate` tests cover the table form, the inline form, the env-group
  and reference contexts, the truncation boundary, and the negative
  controls.
- **10x vendor tools and spacexr/RCTD knowledge.** The generation reference
  table (`oxo_flow_ai::knowledge::builtin::TOOL_TABLE`, injected into the
  shared generation prompt) gained `cellranger-arc` and `spaceranger`
  entries (vendor-only EULA pipelines with no Bioconda package: run from an
  operator-supplied image with `environment = { docker = "..." }` or
  `{ singularity = "docker://..." }`, never `container`; real commands,
  including `spaceranger count --probe-set`) and a `spacexr` entry that
  teaches the real packaging sources: Bioconda `r-spacexr` (currently
  2.2.1) and Bioconductor, with `environment = { conda =
  "bioconda::r-spacexr=<version>" }` preferred and a pinned R image as the
  alternative; a run-time `remotes::install_github(...)` needs network and
  is not reproducible. The prompt's environment section and quality
  checklist state the same policy, and the commercial-tool registry notes
  (`commercial_tools.jsonl` plus its refresh script) carry the 10x
  guidance. The auto-refreshed skillgraph docs already contain the
  spacexr/RCTD protocol; the durable curated guidance lives in the
  built-in table and prompt because the skillgraph JSONL is regenerated
  from the upstream MCP. Retrieval tests are offline (`ToolRef::find`,
  `format_tool_table`, registry formatting, and prompt assertions); no
  network and no provider call.
- **Test coverage.** `make ci` includes the new unit tests: advisory-only
  D003/D004, TYPE-008, and SCI-PIPE-FAIL-DISABLED fixtures prove (a) the
  fixture really emits the advisory and (b) it produces zero feedback;
  blocking TYPE-001, SCI-BWA-MEM-NO-RG, and D001 fixtures prove the filter
  is non-vacuous; a mixed fixture proves an advisory cannot mask a blocking
  finding; an Arm B test pins that the toggle-off path still ignores
  contract codes. The deterministic Ollama loopback stub in
  `crates/oxo-flow-cli/tests/ai_policy.rs` adds two end-to-end tests: an
  advisory-only draft is accepted with exactly ONE provider request
  (no correction round), and a blocking TYPE-001 draft makes exactly two
  requests under a two-round budget and prints the visible
  correction-round-budget status. No external provider is called. E017 and
  knowledge retrieval have core/AI/CLI tests as described above.
- **Residual.** The classification of the six operational `SCI-*` codes as
  advisory is a policy choice recorded in code and docs, not a property
  the catalog previously had; a future rule needs a deliberate
  blocking/advisory decision. The knowledge entries deliberately do not
  invent numeric vendor versions beyond the reviewer-verified Bioconda
  `r-spacexr` 2.2.1 (the 10x pages are not scriptable): they direct the
  generator to pin the image tag instead. **Not done in L3c:** the #1395
  optimization target's "bound no-progress rounds" has no repeated-draft
  detector — the loop is still bounded only by `max_rounds`; and the
  target's Signac/Seurat knowledge entries were not added because their
  Bioconda package identities were not verified in this layer (no invented
  conda pins). `crates/oxo-flow-cli/src/commands/ai_template.rs` remains
  above the 800-line guideline (it was already over before L3c; this layer
  added tests, no refactor). The #1395 report's counts, p-values, and cost
  figures are unmodified; no v2 campaign has run; PR-05 remains pending.
