# Vision: Verifiable, AI-Native Scientific Workflows

> **Working thesis** — *Formal biological typing and autonomous self-healing for verifiable, AI-native scientific workflows.*
>
> oxo-flow's long-term scientific program: make bioinformatics pipelines machine-checkable artifacts that an AI can synthesize, an engine can verify before compute, and evidence systems can reproduce years later — with explicit, honest maturity labels for everything not yet shipped.

This page is the narrative source for the project's scientific direction. Every claim is anchored to something that exists today (a command, a diagnostic family, a test suite) or carries an explicit maturity label from [ROADMAP Phase 12](https://github.com/Traitome/oxo-flow/blob/main/ROADMAP.md). Nothing on this page should be read as peer-reviewed scientific evidence; the bioRxiv preprint cited at the end has not been peer reviewed.

---

## 1. The problem: script-driven pipelines meet AI-generated code

The dominant workflow engines were designed for humans writing code by hand. Snakemake embeds arbitrary Python; Nextflow wires data through Groovy channel operators (`.mix()`, `.combine()`, closures). That expressiveness is a genuine strength for human authors — and it becomes a liability when the author is a model:

- **Unknowable graphs.** In both systems the DAG is whatever the script computes at runtime. Nothing can fully verify dependencies, resource needs, or data contracts before the first job starts — so an LLM hallucination surfaces as a 3 a.m. failure on node 400, not as a rejected file.
- **Generation difficulty.** Channel-operator reasoning and Turing-complete embedded code give models room to invent deadlocks, races, and non-deterministic wiring that only manifest at runtime.
- **Opaque repair loops.** Runtime failures surface as deep stack traces; neither engine ships a structured, machine-readable failure taxonomy a repair agent can act on deterministically.

| Dimension | Nextflow (Groovy DSL2) | Snakemake (Python-embedded) | oxo-flow (declarative TOML + Rust) |
|---|---|---|---|
| **LLM generation difficulty** | High — closures and channel operators, runtime deadlocks possible | Medium–high — embedded Python, hidden side effects | Low — schema-validated key-value data, hard syntax boundary |
| **Static verification before compute** | Hard — graph is whatever Groovy evaluates at runtime | Hard — input/output sets require executing Python | Native — static DAG compiled and checked (`validate` → `dry-run` → `lint`) before any job starts |
| **Machine-readable failure contract** | Runtime stack traces | Python tracebacks | Stable `E`/`W`/`SCI-*`/`TYPE-*` codes, `--json` on every gate, structured `{code, message, detail, suggestion}` errors |

The table is an architectural comparison, not a benchmark; measured generation quality and cost live in the deterministic `eval/frontier/` harness.

The point is not that dynamic DSLs are bad — they remain unmatched for free-form programmatic logic, and the nf-core / Snakemake ecosystem's accumulated domain knowledge is a real moat we address separately (see innovation 3). The point is a deliberate bet: **for AI-authored, cohort-scale production pipelines, verifiability matters more than expressiveness**, and the ecosystem lacks an engine designed around that bet.

## 2. The path: from script-driven to semantic-driven

Three moves turn that bet into an architecture:

1. **Collapse the input side.** Humans (and agents) stop hand-maintaining pipeline code. Natural language and normalized protocols enter `oxo-flow template --ai` or the web copilot, run the shared `PipelineGenAgent` through an orchestrator, and the output must pass the engine's own schema/validate gates before it can ever execute. Generation is engine-validated, not trust-me.
2. **Standardize the intermediate representation.** A `.oxoflow` file is not configuration sugar — it is a deterministic, schema-gated intermediate representation of the pipeline: pure declarative data from which the static DAG, the environment plan, and the evidence record are all derived. One IR, four surfaces (CLI, Web Studio, VS Code IDE, desktop), zero shadow APIs.
3. **Raise the output side.** The engine, not the user, carries correctness and resilience: biological type contracts across DAG edges, curated scientific preflight rules, structured diagnostics, checkpoint/provenance evidence, and — as the research agenda matures — bounded autonomous repair.

## 3. Four methodological innovations

Each innovation states the claim, what ships today, and what evidence is still required. Maturity labels follow ROADMAP Phase 12.

### 3.1 BioTypes — biological semantics on DAG edges

**Claim.** Path-text matching is the wrong substrate for pipeline correctness. Files flowing between stages should carry biological contracts — format, sort order, index accompaniment, reference build, read groups, extensible attributes — that the compiler checks statically.

**Shipped today.** The optional `[types.*]` system: named contracts referenced by rules, checked in `oxo-flow validate` and in run preflight. Violations produce `TYPE-001`–`TYPE-007` diagnostics with remediation hints (plus advisory `TYPE-008`/`TYPE-009`/`TYPE-010` for unverifiable edges — a typed consumer fed by an untyped producer, a build-incomplete pair, or a typed pair whose channels do not line up); where the fix is mechanical the diagnostic synthesizes the command (e.g. `samtools sort` for a queryname-sorted BAM feeding a coordinate-indexed consumer; `samtools index` for a missing companion index), surfaced verbatim as the diagnostic's `coercion_rule` field and a labelled `coercion:` line. — *Implemented; governed pre-sign-off measurement, POSITIVE (pre-sign-off), on the 83-case post-freeze expected-reject set (2026-11-27): 116 sealed cases (83 expected-reject + 24 authored controls + 9 pre-existing gallery controls), 33 true-accept / 0 false-accept / 83 true-reject / 0 false-reject, exact 95% upper bound 4.35% ≤ `τ_FA = 0.05`, codes 116/116. The result is static `validate`-surface validation only, single arm — not execution evidence or biological truth; bounded to the sealed corpus; **not confirmatory and not publication-ready** (PR-05 §2, amendment 11). Independent reanalysis and PR-05 C1 sign-off PENDING; promotion to a confirmatory result requires an approving C1 disposition; PR-05 must adjudicate the control floor and pilot-disjointness interpretation ([erratum](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/biotype-truthset-governed-erratum-2026-11-28.md)).*

**Exit evidence.** False-positive analysis against a representative corpus of real pipelines; independent reanalysis of the governed truth set and PR-05 reviewer sign-off; literature-backed rule review (ROADMAP Stage 12.2).

### 3.2 Autonomous self-healing runtime

**Claim.** Long genomic computations fail for four stacked reasons — system resources, data defects, algorithm parameters, biology-level surprises. A workflow engine should diagnose across those layers and apply *bounded* remediation, not just pattern-match stderr.

**Shipped today.** 31 domain diagnostic patterns with stable codes; curated scientific preflight (`SCI-*`: e.g. VQSR cohort-size, BQSR known-sites, Mutect2 tumor-only pitfalls) executed in `dry-run`; `--ai-recover` diagnosis with safety-gated repair proposals; a separate seeded-failure harness (`eval/interpretation/`) that scores `report --ai` interpretation across three providers. — *Diagnosis implemented; interpretation is measured; repair now runs a verified-repair loop (`REPAIR_RERUN_SUCCEEDED` on the run path) — the 2026-11-29 regeneration on current main records the 13-case campaign at 6/13 applied, 6/13 verified, and 6/13 rerun successfully: 6/6 infrastructure seeded classes (the 3 original infra seeds plus cpu_limit, ulimit, and shared_library added by #1278), 0/4 admission-abort cases (repair-eligible since #1265, but this provider/model produced no auto-appliable patch), and 3 advisory SCI findings with no runtime fault — committed raw evidence in `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`, stated plainly, not hidden.*

**Exit evidence.** Probabilistic fault-attribution model beyond deterministic patterns; applied-repair verified by successful reruns on a seeded fault-injection benchmark; pre-registered analysis.

### 3.3 Universal ecosystem transpiler

**Claim.** A new engine cannot ask the field to abandon nf-core modules and community Snakemake rules; it must ingest them — and the translation should itself be an analysis artifact (typed, reviewed, diffable), not a lossy copy-paste.

**Shipped today.** `oxo-flow import` translates a deterministic Nextflow DSL2 / Snakemake subset to `.oxoflow`; every construct outside the documented subset is a hard error that names the construct, and the generated workflow is parsed and statically validated before it is written. Coverage is prototype-grade — complex channel logic and embedded code require review plus the static gates (see [LIMITATIONS](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)). — *Prototype.*

**Exit evidence.** Representative-corpus coverage, semantic-equivalence tests, unsupported-construct reporting, round-trip review (ROADMAP Stage 12.3).

### 3.4 Cryptographic provenance

**Claim.** Reproduction requires evidence, not timestamp conventions. Run identity should be anchored on content hashes across outputs, configuration, and protected inputs.

**Shipped today.** `--provenance` records SHA-256 checksums of declared outputs into the checkpoint — on both execution paths: the local executor hashes at task completion and the cluster path hashes as each job settles. Configuration fingerprints, environment identities, and `protected_data_trees` drift audits ride alongside; `oxo-flow provenance verify --json` audits recorded checksums and is consumed by the web API (`GET /api/runs/{id}/provenance-verify`). Recorded checksums take precedence over `mtime`, which is demoted to a bounded fallback.

**Exit evidence.** Cross-architecture reproduction campaigns that distinguish floating-point drift from logic drift (x86 → ARM/RISC-V) — a measurement program, not a code feature. A first **governed pre-sign-off** native x86_64 ↔ aarch64 campaign now exists ([report](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cross-arch-provenance-governed-2026-11-27.md)): two deterministic workflows, 24 declared artifacts in eight classes, one pinned multi-arch manifest-list digest, native `linux/amd64` and native `linux/arm64` (no qemu), and an excluded `uname -m` negative control. 24/24 artifacts were SHA-256 identical (100%, exact 95% CI [85.75%, 100%]); under the frozen rule the category is **POSITIVE (pre-sign-off)**. A post-hoc effective-unit sensitivity (epic #1445 L2a; no change to the frozen decision) records the 24 artifacts as 2 workflows / 8 classes: the all-identical exact 95% lower bound is 0.158 at workflow level and 0.631 at class level, both below `τ_ARCH = 0.80`, so the POSITIVE depends on the pre-registered artifact-level unit and the interval describes this fixed corpus rather than population precision. The claim is bounded to this corpus and these tool versions; it is **not confirmatory and not publication-ready**, and PR-05 C4 independent sign-off (promotion requires an approving C4 disposition), independent replication, RISC-V, other environment backends, and the environment-lock matrix with differing tool versions remain outstanding.

## 4. The empirical program

Methodological claims are nothing without measurement infrastructure:

- **Production deployments.** The cluster path is exercised by live production Slurm deployments as well as CI; crash-restart, cluster observability, dispatch-order, and CPU-oversubscription failure modes found there were fixed upstream with regression tests on `main` . This is operational evidence — it does not substitute for controlled benchmarks, and no measured throughput, cost data, or completed cohort-scale campaign exists yet. Deployment specifics are operational records and are not part of this repository.
- **Deterministic AI evaluations.** `eval/frontier/`, `eval/gold/`, and `eval/interpretation/` score generation and interpretation quality with deterministic checks and negative controls; provider-backed runs record git SHA, gold/knowledge hashes, and per-trial metadata in capture manifests so results are auditable. The CI gate runs the deterministic harness and gold-consistency checks, not paid provider calls. A pre-registered 36-intent × 3-arm × 3-seed execution (2026-11-28, [`ai-synthesis-ablation-governed-2026-11-28.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md)) measured Arm A `unconstrained` 0/108, Arm B `syntax-only` 92/108, and Arm C `full-contract` 49/108 intention-to-treat; all 59 C failures were one contiguous provider transport outage before generation, so the ITT B > C is not a contract-feedback effect. The pre-registered primary is exact McNemar with Holm adjustment (raw B vs C exact p = 1.6e-11, Holm-adjusted p < 1e-6; Edwards sensitivity raw p = 9.0e-10). The gate-level per-protocol subset is null (B 47/48 vs C 48/48), but the session-level subset is C 39/48 vs B 48/48 (exact p = 0.0039): in the matched set, 8 C gate successes exhausted the correction-round budget after advisory D003/D004 warnings were fed back as hard failures, and 1 ended in a transport error (the full 108-cell arm has 9 max-round exhaustions). C costs roughly 1.9× input / 2.1× output tokens and 1.8× wall time. The intents are not held out and no publication claim is made. An independent post-hoc audit (15 specified SOUND + 3 vague SOUND, 10 AMBIGUOUS, 6 GATE-UNFAIR, 1 FLAWED, 1 DUPLICATE) and a gate-passing but scientifically invalid `wgbs-bismark` bwa-mem → `bismark_methylation_extractor` counterexample show that gate success is structural validity, not scientific correctness. A corrected v2 intent set (`eval/frontier/intents-v2.json`, same 36 ids/tiers/domains) fixes those 18 findings, aligns `requires` with the intent text, and is the default for new campaigns; the 2026-11-28 result above remains the v1 development-set execution.
- **Controlled benchmark campaigns.** The remaining exit evidence for publication-tier claims (held-out intents, multiple seeds/models/providers, run-level cost/failure data, human-factors study) is specified in ROADMAP Stage 12.4. The matched three-arm synthesis ablation has now run as a pre-registered execution on the development intent set (2026-11-28), but its C arm was confounded by a provider outage and the intents are not held out; The v3 held-out multi-provider execution completed on 2026-12-02 (648 cells; Arm A 0/198, Arm B 89/198, Arm C 74/198; per-provider exact p = 0.1460 / 0.4545 / 0.3018, Holm non-significant; pooled secondary p = 0.0315; engine-arm failures were dominated by provider infrastructure, so these are not capability estimates — see the [v3 report](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md)), so what remains is a stable-provider rerun and the human-factors study. Production deployments are the intended substrate for a future pre-registered scalability campaign.

## 5. Verification snapshot (2026-11-26)

The quantitative claims on this page were re-checked against `main@99bb8b56` on 2026-11-26, after the audit-chain merge `dedc1121` (which added the `audit` subcommand and its two endpoints) plus the metadata-contract and Kubernetes-image-render merges; the cluster `--provenance` behavior was re-verified after #1096 (`main@3406208f`); the mechanism-level claims were first checked against `main@55dddf3c` on 2026-11-17. The numeric claims that have a machine-readable source are enforced by `make claims-check` against [`docs/claims.json`](https://github.com/Traitome/oxo-flow/blob/main/docs/claims.json), so this snapshot cannot drift silently:

- 41 CLI subcommands; 104 OpenAPI paths / 120 operations served by `GET /api/openapi.json` (default build, non-HPC mode).
- 31 built-in diagnostic patterns; biological type contracts firing on a deliberately mismatched workflow (`TYPE-001`–`TYPE-003` observed live, `TYPE-004`–`TYPE-010` covered by unit tests; `TYPE-008`/`TYPE-009`/`TYPE-010` are advisory unverifiable-edge codes).
- 62 prebuilt cluster and re-entry integration tests passing on a Linux host:
  42 cluster tests (`cluster_backend` 11, `cluster_run_profile` 21,
  `cluster_submit` 9, `web_cluster_key_exposure` 1) plus 20 re-entry tests
  (`reentry_cohort_replay` 2, `reentry_crash_matrix` 9, `reentry_integration`
  9), with no ignored tests.
- Live `[engine] dispatch_order` (local execution), run-aware `cluster status --json` / `cluster logs`, interrupted-rule re-queue, `provenance verify`, and the strict-placeholder gate exercised on a mock-Slurm Linux host.

A check that contradicted a documented claim was treated as a documentation defect and corrected on this page and in the command reference.

## 6. What we do not claim

The honesty charter, so the above can be trusted:

- No peer-reviewed claim is made; a bioRxiv preprint is cited on this page, but there is no journal acceptance, independent replication, or journal-ready artifact package (ROADMAP Stage 12.4: *Planned / blocked*).
- Type contracts detect declared state mismatches; they do not prove biological correctness.
- Provenance anchors reproducibility evidence; bitwise reproduction across all tools and hardware is not guaranteed.
- Repair proposals are experimental until independently verified by a successful rerun — in the enlarged 13-case seeded fault-injection campaign the loop closes 6/13 cases end-to-end (2026-11-29 re-run/regeneration on current main with the operator DeepSeek endpoint, not the historical GLM run; 6/6 of the infrastructure classes: the 3 original infra faults plus 3 held-out classes added by #1278; 0/4 admission-abort cases received an auto-applied patch after #1265 made them repair-eligible, and the 3 SCI findings are advisory — committed raw evidence in `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`).
- PostgreSQL storage parity, cloud-batch executors, and tenant isolation carry explicit unproven/prototype labels (ROADMAP Stage 12.1). The tenant-isolation label is now dimensional, not wholesale: the environment allowlist and the CPU/memory/process rlimits are enforced on every web-spawned run (Linux rlimits where available), and — behind the opt-in kernel Landlock sandbox (`OXO_FLOW_WEB_SANDBOX=landlock`) on Linux 5.13+ — filesystem isolation is kernel-enforced (TCP denial on kernel 6.7+), with the enforced dimensions adversarially tested through the real spawn path (`rb01_sandbox_adversarial.rs`). An independent opt-in per-run user + PID namespace mode (`OXO_FLOW_WEB_ISOLATION=userns`, Linux) hides host processes and blocks run-to-host and cross-tenant signals; the boundary is one-directional — host-side signals still reach the run, which is how cancel works — and the dimensions are adversarially tested through the same spawn path (`rb01_userns_adversarial.rs`, live evidence in `docs/superpowers/audits/userns-isolation-2026-11-27.md`). A third prototype mode (`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`, issue #1520 OPT-20, pending security review) composes a per-run cgroup, a per-run dedicated uid, and workdir/tmpdir confinement under an explicit root-server contract (`rb01_cgroup_uid_adversarial.rs`); UDP/ICMP, per-tenant containers, and the boundary itself when the operator leaves every mode off remain unenforced — the residual matrix in the web API reference is the source of truth.

## Citing

> **Shixiang Wang**, *oxo-flow: compiled, memory-safe bioinformatics workflow orchestration*, bioRxiv, 2026, [https://doi.org/10.64898/2026.06.11.731578](https://doi.org/10.64898/2026.06.11.731578)
