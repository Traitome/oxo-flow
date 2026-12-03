<div align="center">

<img src="logo.svg" width="140" hspace="10" vspace="6" alt="oxo-flow logo">

<h1>oxo-flow</h1>

<p><strong>The verifiable bioinformatics workflow engine for AI-native science — declarative TOML compiled to a static DAG, machine-checkable evidence at every gate, and an AI companion whose generated pipelines must pass those gates.</strong></p>

| | |
|:---|:---|
| **Build & status** | [![CI](https://github.com/Traitome/oxo-flow/actions/workflows/ci.yml/badge.svg)](https://github.com/Traitome/oxo-flow/actions/workflows/ci.yml) [![GitHub release](https://img.shields.io/github/v/release/Traitome/oxo-flow?label=release&style=flat-square)](https://github.com/Traitome/oxo-flow/releases) [![Docs](https://img.shields.io/badge/docs-guide-blue?style=flat-square)](https://traitome.github.io/oxo-flow/latest/) [![License](https://img.shields.io/badge/license-Apache%202.0%20%7C%20Dual-blue?style=flat-square)](#license) |
| **Install** | [![Crates.io](https://img.shields.io/crates/v/oxo-flow-core?label=crates.io&style=flat-square)](https://crates.io/crates/oxo-flow-core) [![bioconda](https://img.shields.io/conda/vn/bioconda/oxo-flow-cli?style=flat-square)](https://anaconda.org/bioconda/oxo-flow-cli) [![docker image](https://img.shields.io/badge/docker%20image-ghcr.io%2Ftraitome%2Foxo--flow-2496ED?logo=docker&logoColor=white&style=flat-square)](https://github.com/Traitome/oxo-flow/pkgs/container/oxo-flow) [![MSRV](https://img.shields.io/badge/MSRV-1.98.0-orange?style=flat-square)](rust-toolchain.toml) [![Rust](https://img.shields.io/badge/rust-2024_edition-orange?style=flat-square)](https://doc.rust-lang.org/edition-guide/) [![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20macOS-lightgrey?style=flat-square)](#quick-start) |
| **Adoption** | [![ghcr pulls](https://img.shields.io/badge/ghcr%20pulls%204.69K-1.3K/30d-2496ED?logo=docker&logoColor=white&style=flat-square)](https://github.com/Traitome/oxo-flow/pkgs/container/oxo-flow) [![GitHub downloads](https://img.shields.io/github/downloads/Traitome/oxo-flow/total?label=github%20downloads&style=flat-square)](https://github.com/Traitome/oxo-flow/releases) [![bioconda downloads](https://img.shields.io/conda/dn/bioconda/oxo-flow-cli?style=flat-square)](https://anaconda.org/bioconda/oxo-flow-cli) [![cargo installs](https://img.shields.io/crates/d/oxo-flow-cli?label=cargo%20installs&style=flat-square)](https://crates.io/crates/oxo-flow-cli) [![open vsx](https://img.shields.io/open-vsx/v/traitome/oxo-flow?label=open%20vsx&style=flat-square)](https://open-vsx.org/extension/traitome/oxo-flow) [![open vsx installs](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fopen-vsx.org%2Fapi%2Ftraitome%2Foxo-flow%2Flatest&query=%24.downloadCount&label=open%20vsx%20installs&style=flat-square)](https://open-vsx.org/extension/traitome/oxo-flow) |
| **Community** | [![Community workflows](https://img.shields.io/badge/community-workflows_%2B_tutorials-2496ED?style=flat-square)](https://oxo-flow-community.github.io/) [![contributors](https://img.shields.io/github/contributors/Traitome/oxo-flow?style=flat-square)](https://github.com/Traitome/oxo-flow/graphs/contributors) [![GitHub stars](https://img.shields.io/github/stars/Traitome/oxo-flow?style=flat-square)](https://github.com/Traitome/oxo-flow/stargazers) [![Ask DeepWiki](https://img.shields.io/badge/Ask_DeepWiki-AI_docs-6E56CF?style=flat-square)](https://deepwiki.com/Traitome/oxo-flow) |

[Documentation](https://traitome.github.io/oxo-flow/latest/) · [Workflow Gallery](https://traitome.github.io/oxo-flow/latest/gallery/) · [Community](https://oxo-flow-community.github.io/) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

</div>

---

## What is oxo-flow?

oxo-flow is a high-performance bioinformatics pipeline engine built in Rust. It compiles workflows into Directed Acyclic Graphs and orchestrates execution with native concurrency, per-rule environment isolation, and AI assistance grounded in engine APIs — all from a single binary.

> 🧬 **Community:** browse curated, rated, ready-to-run workflows — ports of popular nf-core & Snakemake pipelines, original designs, and community submissions — at [oxo-flow-community](https://oxo-flow-community.github.io/).

- 🤖 **AI Companion & Scientist Team** — Grounded on deterministic engine APIs: engine-validated pipeline generation and refinement, 31 domain diagnostic patterns, experimental repair proposals, and an opt-in Scientist Team multi-agent review profile. Powered by Claude, OpenAI, DeepSeek, or local Ollama.
- 🔀 **DAG-first engine** — Full static planning before compute: automatic dependency resolution, topological ordering, cycle detection, and target-driven (`-t`) minimal rule scheduling.
- 🛡️ **Physical resource & disk guards** — Multi-stage runtime disk-pressure guard (`min_free_disk` / `reclaim_free_disk` with cascade tombstone reclamation), global scratch directory isolation (`tmp_dir` / `OXO_FLOW_TMPDIR`), concurrency-aware CPU/memory scheduling, and declared GPU/disk requirements validated and translated for cluster backends.
- 📦 **8 isolated environment backends** — conda, mamba, pixi, docker, singularity, venv, system, and HPC modules — with per-rule isolation and an opt-in content-addressable store (`OXO_FLOW_ENV_STORE`) reclaimed explicitly via `oxo-flow env gc`.
- 🔒 **Provenance and integrity controls** — With `--provenance`, run evidence records SHA-256 output checksums on both the local and cluster execution paths, alongside configuration fingerprints, environment identities, and protected data tree audits (`protected_data_trees`); recorded checksums take precedence, with file modification timestamps (`mtime`) used only as a bounded fallback.
- ⚡ **Rust performance & safety** — Compiled native binary with no embedded Python or JVM runtime, Tokio concurrency, and `#![forbid(unsafe_code)]` in every workspace crate; bioinformatics tools, containers, and environment managers remain explicit external dependencies. No absolute startup/memory figure is claimed: reproducible benchmarks with their limits live in [`BENCHMARKS.md`](crates/oxo-flow-core/benches/BENCHMARKS.md) and [`benches/comparative/`](benches/comparative/README.md), and deployment figures should be measured on your hardware (see [Deployment Modes](docs/guide/src/how-to/deploy-modes.md#performance)).
- 🌐 **Modern Web Studio & Desktop shell** — Embedded React 19 SPA with interactive DAG canvas (React Flow + d3-dag), CodeMirror 6 TOML editor, and native desktop app (`oxo-flow-desktop`, wry + tao).
- 🧩 **First-party VS Code IDE** — `traitome.oxo-flow` extension published on both [Open VSX](https://open-vsx.org/extension/traitome/oxo-flow) and the [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=traitome.oxo-flow): schema-driven completion, background diagnostics, canonical formatting, and one-click run/dry-run/graph/resume actions.
- 📊 **Reporting designed for clinical review** — Deterministic HTML, JSON, Markdown, and PDF reports generated from checkpoint data; real tool QC metric parsing (fastp, STAR, bcftools, etc.), R-friendly TSV export (`--r-data`), and automated run snapshots. Clinical qualification is a separate evidence and governance process.
- 🗄️ **Checkpoint resume** — JSON-persisted execution state; resume interrupted workflows from the last checkpointed rule, with reuse governed by recorded freshness, output-manifest content verification, and provenance checks.
- 🚀 **Three deployment modes** — Personal workstation, team server with OAuth2 (ORCID/GitHub), or HPC cluster submit panel — all from the exact same binary.

### Architecture at a glance

```text
                    ┌────────────────────────────────────────┐
                    │            Interaction Layer           │
                    │  CLI (40 subcommands) │ Web (React 19) │
                    │  VS Code Extension    │ Desktop (Wry)  │
                    └──────────────────┬─────────────────────┘
                                       │
             ┌─────────────────────────┼─────────────────────────┐
             ▼                         ▼                         ▼
 ┌───────────────────────┐   ┌───────────────────────┐   ┌───────────────────────┐
 │     oxo-flow-ai       │   │     oxo-flow-core     │   │     oxo-flow-web      │
 │ Multi-backend LLMs    │   │ Static DAG Engine     │   │ Axum REST API (100+)  │
 │ Embedded Bio-KBs      │◄─►│ Wildcard Expansion    │◄─►│ SSE Realtime Bus      │
 │ Agent Orchestrator    │   │ Checkpoint/Provenance │   │ SQLite / PostgreSQL   │
 │ Scientist Team Loop   │   │ 8 Environment Backends│   │ Diagnostics (31)      │
 └───────────────────────┘   └───────────┬───────────┘   └───────────────────────┘
                                         │
                                         ▼
                           ┌───────────────────────────┐
                           │      Execution Layer      │
                           │ Local Process (Tokio)     │
                           │ HPC: Slurm/PBS/SGE/LSF    │
                           │ k8s / AWS Batch / GCP     │
                           │ S3 / GCS Staging Engine   │
                           └───────────────────────────┘
```

## Built for people and agents

The same engine serves both audiences — an agent calls the same gates a person does and gets the same evidence back. There is no shadow API and no "AI-only" execution path.

**For people**

- One engine, four first-party surfaces: the CLI (with an embedded web server), the React 19 Web Studio (interactive DAG canvas + TOML editor), the VS Code extension, and a native desktop shell.
- Guided static gates — `validate` → `dry-run` → `lint` — with stable `E`/`W` diagnostic codes and remediation suggestions, before any compute.
- Readable execution: checkpoint resume, provenance records (`--provenance`, `provenance verify`), and HTML/JSON/Markdown/PDF reports generated from checkpoint data.
- Physically grounded runtime: 8 environment backends, disk-pressure guard (`min_free_disk` / `reclaim_free_disk`), scratch isolation (`tmp_dir`), and content-addressed invalidation.

**For agents**

- `oxo-flow agent-docs` scaffolds `AGENTS.md`, `CLAUDE.md`, and the full `SKILL.md` operating manual into a project — the manual ships inside the binary, so it works offline from the same single file you run.
- Deterministic contract: every gate supports `--json` with stable diagnostic codes and exit codes; errors use the structured `{code, message, detail, suggestion}` shape.
- AI-generated pipelines are compiler-validated, not trust-me: `template --ai` and the web copilot run the same `PipelineGenAgent` through an orchestrator whose output must pass the engine's own schema/validate gates.
- Safety by construction: the skill's data-safety contract (inputs read-only, scratch confined to the project, append-only operation journal), `[engine] protected_data_trees` drift detection, and an explicit `OXO_FLOW_AI_PROVIDER=disabled` pin that no persisted tier can override.
- Self-contained knowledge: Bioconda, bio.tools, nf-core module, and pipeline-graph indexes are embedded in the binary; no network round-trip is required to validate a workflow.

See [AGENTS.md](AGENTS.md) for the contributor/agent context and [`docs/guide/src/SKILL.md`](docs/guide/src/SKILL.md) for the canonical operating manual.

## Why oxo-flow?

| Feature | **oxo-flow** | Snakemake | Nextflow |
|---------|------------|-----------|----------|
| **Language** | Rust — compiled, type-safe, `#![forbid(unsafe_code)]` in the core, AI, CLI, and web crates | Python | Groovy/JVM |
| **Startup & runtime** | Native binary — no interpreter or JVM to start | Python interpreter startup | JVM startup |
| **Workflow format** | TOML (`.oxoflow`) — declarative, composable | Snakefile (Python DSL) | Nextflow DSL (Groovy) |
| **Execution planning** | Pure DAG compiled & verified before compute; target-driven (`-t`) minimal subgraphs | Dynamic DAG evaluated by Python runtime | Dataflow channels dynamically wired at runtime |
| **Reproducibility model** | SHA-256 output checksums with `--provenance` (local and cluster runs), config fingerprints, protected data tree audits; recorded checksums take precedence over file timestamps | File modification timestamp (`mtime`), sensitive to clock/NFS drift | Task hash cache (`.nextflow/cache`) built primarily from input content hashes |
| **Disk & scratch safety** | Built-in runtime disk-pressure guard (Hold/Reclaim ladder) + global `tmp_dir` scratch isolation | No engine-level disk-pressure guard; tools use the system temp directory by default | Disk monitoring via Wave/Tower; no engine-level cascade reclamation |
| **Environment support** | 8 backends — conda, mamba, pixi, docker, singularity, venv, system, modules — per-rule | conda, singularity, docker | conda, docker, singularity, modules |
| **Web interface** | Built-in React 19 SPA + 100+ OpenAPI operations + SSE live events | External Snakemake-UI / panoptes | Nextflow Tower / Seqera Platform (commercial) |
| **Editor & IDE** | First-party VS Code IDE (Open VSX + VS Code Marketplace) & native desktop shell | Community editor plugins | Community editor plugins |
| **Reporting** | Built-in HTML/JSON/Markdown/PDF reports from checkpoint data + domain QC parser + `--r-data` TSV | Via MultiQC | Via Nextflow Tower / MultiQC |
| **Cluster backends** | SLURM, PBS, SGE, LSF, Kubernetes, AWS Batch, GCP Batch, Tencent Batch | SLURM, PBS, SGE, LSF | SLURM, PBS, SGE, LSF, k8s, AWS Batch |
| **Security** | Shell sanitization, path traversal prevention, rate limiting, and a dimensional tenant boundary: environment allowlist (always on), Linux CPU/memory/process rlimits, an opt-in kernel Landlock filesystem/TCP sandbox, and an opt-in per-run user + PID namespace (`OXO_FLOW_WEB_ISOLATION=userns`, Linux, fail-closed) that hides host processes and blocks run-to-host/cross-tenant signals (host-side signals still reach the run — that is how cancel works). Every mode is fail-closed when requested; UDP/ICMP, per-run uid, per-tenant containers, and the isolation-off mode remain residuals | No built-in web auth/rate limiting | No built-in web auth/rate limiting (Tower adds commercial auth) |
| **AI Companion** | Architectural citizen — unified agent, 31 domain diagnostic patterns, Scientist Team | Not built-in | Not built-in |
| **Testing** | Rust unit/integration suites, schema-drift checks, and deterministic AI-eval harness + gold gates in CI; provider-backed benchmark runs record git SHA and content hashes per capture | pytest-based | Spock / varied |

Comparison statements describe architectural defaults, not measured benchmarks; performance and generation quality are evaluated separately in the `eval/` harnesses.

## Why a new engine for the AI era?

The dominant workflow engines were designed for humans writing code by hand — and that is precisely where they strain in an AI-authored pipeline world. Snakemake embeds arbitrary Python; Nextflow wires data through Groovy channel operators. Both are expressive for people, but in both the DAG is *whatever the script computes at runtime*: fully verifying dependencies, data contracts, or resources means executing the script itself, so a model's hallucination surfaces as a 3 a.m. failure on node 400 instead of a rejected file.

| Dimension | Nextflow (Groovy DSL2) | Snakemake (Python-embedded) | oxo-flow |
|---|---|---|---|
| **AI generation difficulty** | High — closures, channel operators, runtime deadlocks | Medium–high — embedded Python, hidden side effects | Low — schema-validated declarative TOML with a hard syntax boundary |
| **Static verification before compute** | Hard — graph is whatever Groovy evaluates | Hard — input/output sets require executing Python | Native — `validate` → `dry-run` → `lint` compile the static DAG before any job runs |
| **Machine-readable failure contract** | Runtime stack traces | Python tracebacks | Stable `E`/`W`/`SCI-*`/`TYPE-*` codes, `--json` on every gate, structured `{code, message, detail, suggestion}` errors |

These are structural comparisons, not measured benchmarks; generation quality and cost are tracked separately in the deterministic `eval/frontier/` harness.

oxo-flow's answer runs in three moves: **collapse the input side** (natural language in, engine-validated `.oxoflow` out — `template --ai` output must pass the engine's own gates), **standardize the intermediate representation** (`.oxoflow` is a deterministic, schema-gated IR from which the DAG, environment plan, and evidence record are all derived), and **raise the output side** (biological type contracts, scientific preflight, structured diagnostics, cryptographic provenance — the engine carries the checkable part of correctness, not the user's scientific judgment).

The trade-off is stated honestly: dynamic DSLs remain unmatched for free-form programmatic logic, and the ecosystem's domain knowledge (nf-core, community rules) is real. The full paradigm analysis, the scientific thesis behind these moves, and their explicit maturity labels live in the [Vision](docs/guide/src/vision.md) page.

## The research program

Four design bets anchor the research program. Each is labeled by maturity: what ships today, and what evidence is still missing (details and exit criteria in the [Vision](docs/guide/src/vision.md) page and [ROADMAP Phase 12](ROADMAP.md#phase-12-research-program-toward-industrial-and-publication-grade-workflow-science)):

1. **BioTypes — biological semantics on DAG edges.** Files crossing DAG edges carry contracts (format, sort order, reference build, index, read groups). Shipped: `[types.*]` declarations checked statically by `validate`/preflight; `TYPE-001`–`TYPE-010` diagnostics (`TYPE-008`/`TYPE-009`/`TYPE-010` advisory) carry remediation hints and synthesize ready-to-run coercion commands where the fix is mechanical (e.g. `samtools sort` for a sort-order mismatch). **Governed pre-sign-off measurement (2026-11-27, #1396): POSITIVE (pre-sign-off) on the 83-case post-freeze expected-reject set.** Pre-registration amendment 2 fixed `τ_FA = 0.05` and `N_min = 73` before any expected-reject case was authored or run. The 116 sealed cases (83 expected-reject + 24 authored acceptance controls + 9 pre-existing gallery controls whose accept outcome was already known) scored 33 true-accept / 0 false-accept / 83 true-reject / 0 false-reject, diagnostic codes 116/116, through the real `validate --json` surface; the exact two-sided 95% upper bound on the false-accept rate is 4.35%, within `τ_FA` ([`biotype-truth-set-governed-2026-11-27.md`](docs/superpowers/audits/biotype-truth-set-governed-2026-11-27.md)). The claim is bounded to this sealed corpus and its dimensions: it is **static `validate`-surface validation only, single arm** — not execution evidence and not biological truth. Independent reanalysis and PR-05 reviewer sign-off are still pending; PR-05 must also adjudicate the ≥30 control floor (24 held-out authored controls, 9 pre-existing) and the pilot-disjointness interpretation ([erratum](docs/superpowers/audits/biotype-truthset-governed-erratum-2026-11-28.md), report §11), so it is not confirmatory and not publication-ready (PR-05 §2, amendment 11); promotion to a confirmatory result requires an approving C1 disposition. The earlier operational 54-case set remains separately reported and is now **exploratory/exposure** (it was measured while `τ_FA` was undecided): 54 independently-authored cases through the real `validate --json` surface scored 32 true-accept / 0 false-accept / 22 true-reject / 0 false-reject (diagnostic codes 54/54) against a report-local operational zero-false-accept criterion, so it **passes** that operational criterion (a report-local sanity check, not a governed decision) ([`biotype-truth-set-2026-11-20.md`](docs/superpowers/audits/biotype-truth-set-2026-11-20.md); first set N=18 in [`...2026-11-19.md`](docs/superpowers/audits/biotype-truth-set-2026-11-19.md)). A real typed pipeline now also exists in the repo — `examples/gallery/17_typed_variant_calling.oxoflow` declares a `[types.*]` / `[rules.types]` contract on every crossing edge, is accepted by `validate`, and is shown load-bearing (a one-sided edit fails `TYPE-001`) (#1272, [`typed-pipeline-evidence-2026-11-20.md`](docs/superpowers/audits/typed-pipeline-evidence-2026-11-20.md)) — closing the prior "no `[types.*]` usage in the repo" gap. The governed corpus drives every non-`generic` format plus the `transform`/`[[include]]`-contributed-type constructs; the remaining breadth boundary is biological truth and real-pipeline false-positive analysis, not contract coverage. The two former false-accepts shared one root cause (a multi-channel typed producer with a typed consumer formed no channel pair and was silently skipped) and are now closed by advisory `TYPE-010` (#1254), alongside the format-implied-compression fix for the former false-reject (#1255); the breadth wave surfaced one further defect, a **documentation** overstatement (the reference claimed CRAM implies BGZF; only BAM does), corrected in the `workflow-format.md` `compression` row — the checker was right.
2. **Autonomous self-healing runtime.** Shipped: 31 domain diagnostic patterns, 55 curated `SCI-*` scientific preflight rules (VQSR cohort size, Mutect2 tumor-only pitfalls, …), `--ai-recover` safety-gated repair proposals, and a seeded-failure interpretation benchmark (`report --ai`, `eval/interpretation/`, three providers: GLM, DeepSeek, Qwen; recovered per-seed raw evidence committed under `docs/superpowers/audits/data/interpretation-recovered-2026-09-13/`). Outstanding: applied-repair verified by successful reruns at scale — in the seeded fault-injection campaign the verified-repair loop currently closes 6/13 cases end-to-end (2026-11-29 regeneration on current main with the operator DeepSeek endpoint — not the historical GLM/school-proxy run; 6/6 infrastructure faults, the original three plus three held-out classes added in #1278; 0/4 admission-abort cases received an auto-applied patch (repair-eligible since #1265, but the 2026-11-29 provider/model returned no corrected workflow for them), and the 3 SCI findings are advisory — committed per-case raw evidence in `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`), and the roadmap tracks the path to broader coverage. A pre-registered three-seed execution of the matched AI-synthesis ablation on the 36-intent development set (2026-11-28) measured Arm A `unconstrained` 0/108, Arm B `syntax-only` 92/108, and Arm C `full-contract` 49/108 (intention-to-treat). All 59 C failures were one contiguous provider transport outage before generation (zero tokens), so the ITT B > C is not a contract-feedback effect. The pre-registered primary is exact McNemar with Holm adjustment (raw B vs C exact p = 1.6e-11, Holm-adjusted p < 1e-6; Edwards sensitivity raw p = 9.0e-10). The gate-level per-protocol matched subset is null (B 47/48 vs C 48/48, p = 1.0), but the session-level subset is C 39/48 vs B 48/48 (exact p = 0.0039): in the matched set, 8 C gate successes exhausted the correction-round budget after advisory D003/D004 reference/binary warnings were fed back as hard failures, and 1 ended in a transport error (the full 108-cell arm has 9 max-round exhaustions). C costs roughly 1.9× input / 2.1× output tokens and 1.8× the wall time on the matched cells. The intents are **not held out** and no publication claim is made; the report, the transport confound, the session-level finding, and the independent intent audit (15 specified SOUND + 3 vague SOUND, 10 AMBIGUOUS, 6 GATE-UNFAIR, 1 FLAWED, 1 DUPLICATE, including a gate-passing but scientifically invalid `wgbs-bismark` counterexample) are in [`docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md`](docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md). The held-out multi-provider v3 execution (648 cells, completed 2026-12-02) found no significant per-provider Arm B vs Arm C difference at layer (d) (exact p = 0.1460 / 0.4545 / 0.3018 for DeepSeek / GLM / Qwen, Holm non-significant; Arm A 0/198, Arm B 89/198, Arm C 74/198), with a consistent C ≤ B direction and a pooled secondary favoring B (p = 0.0315); the Qwen stratum was partly rate-limited (23 HTTP 429 cells), no equivalence claim is made, and the full report is [`docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md`](docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md). A post-hoc mechanism diagnosis found the engine-arm failures were overwhelmingly provider infrastructure (215/432 cells; Arm C carried 114 vs Arm B 101), so these numbers are **not** capability estimates; a stable-provider systematic test plan is committed at `eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`.
3. **Universal ecosystem transpiler.** Shipped: `oxo-flow import` for a deterministic Nextflow DSL2 / Snakemake subset — anything outside the documented subset is a hard error that names the construct, never a silent mistranslation (see [`import`](docs/guide/src/commands/import.md) and [LIMITATIONS.md](LIMITATIONS.md)) — and, as of #1319, the reverse lane: `oxo-flow export-dsl` emits a parsed workflow back to Nextflow DSL2 over the same subset ([`export-dsl`](docs/guide/src/commands/export-dsl.md)), with the fixture-corpus round trip measured at the declared-artifact level (see below). Coverage is still prototype-grade. A measured corpus now exists at the **declared-artifact** level: over all 27 `tests/fixtures/import/**` fixtures the real importer matched 8/8 accepted workflows (rules, DAG edges, resources, environments, declared I/O) and rejected 19, each naming a documented out-of-subset construct. Since the 2026-11-20 addendum the corpus includes real community-derived fixtures — an nf-core DSL2 module and a community-Snakefile rule import cleanly, while two very common nf-core shapes (a dynamic per-module `conda "${moduleDir}/environment.yml"` and bare-`id` metadata) are hard-rejected rather than mistranslated (see [`import-equivalence-2026-11-19.md`](docs/superpowers/audits/import-equivalence-2026-11-19.md), harness `scripts/import-equivalence.sh`). A first **execution**-equivalence triplet now exists too: three intents written natively in oxo-flow, Nextflow and Snakemake, each run on one host over the same inputs and one pinned container digest, produced byte-identical declared outputs (matched 3 / drifted 0 / skipped 0; `docs/superpowers/audits/execution-equivalence-2026-11-21.md`, harness `scripts/execution-equivalence.sh`). The triplet was re-measured on 2026-11-29 with the current reference pins (Nextflow 26.10.6, Snakemake 9.27.2); the as-run records, instrument/binary hashes and host identity are committed in `docs/superpowers/audits/data/execution-equivalence-2026-11-29/`, and a new `--require-executed` gate makes an all-SKIPPED run fail with a distinct exit code instead of a green report-only exit. A first **real-world** execution corpus now exists as well: an nf-core `samtools/faidx` module and a community Snakemake tutorial rule were each run in their native engine and as an imported `.oxoflow` on one host over identical inputs and one pinned image, producing byte-identical declared outputs (executed 2 / matched 2 / drifted 0, six other fixtures honestly skipped with reasons; `docs/superpowers/audits/import-execution-realworld-2026-11-27.md`, harness `scripts/import-execution-equivalence.sh`). Still outstanding: a corpus-wide, multi-tool, multi-host execution-equivalence campaign. The **export round trip** is measured in-tree (`tests/transpile_roundtrip.rs`): over all 27 `tests/fixtures/import/**` fixtures the real importer matched 8/8 accepted workflows; the 4 accepted Nextflow workflows plus the accepted Snakemake fixture whose model carries none of the unexportable fields export and re-import **byte-identically** (5), and the 3 accepted Snakemake workflows declaring `[wildcard_constraints]`, rule `benchmark`, or rule `log` are export-refused naming those constructs — 19 importer-rejected fixtures have no parsed model to export.
4. **Cryptographic provenance.** Shipped: `--provenance` SHA-256 output checksums on both the local and cluster run paths, config fingerprints, environment identities, a workflow-identity quadruple (HEAD SHA + `sha256` content digest of the executed workflow bytes + dirty-tree marker, so two runs of the same uncommitted workflow stay distinguishable, plus an override-aware `workflow_resolved_hash` fingerprint so two runs of the same file under different `--arg` overrides stay distinguishable too — #1350, and, since #1368, a canonical metadata-contract digest binding the typed cohort table the run consumed), and `protected_data_trees` drift audits, auditable via `oxo-flow provenance verify --json` (which re-hashes the workflow file against the recorded digest; a post-run workflow edit is a verification finding) and the web API. A portable, optionally Ed25519-signed run attestation (`oxo-flow provenance attest` / `attest-verify`, format `oxo-flow.attestation/v1`) binds the recorded workflow identity, includes, config, input/output checksums, environment identity and outcome into one canonical document — the format and its explicit NOT-bound list are in the provenance command reference. Outstanding: cross-architecture reproduction measurement beyond the first governed corpus. A first field observation now exists (#1166, [`docs/superpowers/audits/cross-arch-provenance-2026-11-19.md`](docs/superpowers/audits/cross-arch-provenance-2026-11-19.md)) — the same pinned workflow on macOS-arm64 and Linux-x86_64 at one commit produced SHA-256-identical pure-text, `gzip -n` compressed, and IEEE-754 float artifacts, with the one differing derived report attributed to BSD-vs-GNU `wc`/`sort` tool behavior; it is an OS-confounded `system`-backend observation. A non-OS-confounded two-architecture run now also exists (#1166, [`docs/superpowers/audits/cross-arch-provenance-container-2026-11-20.md`](docs/superpowers/audits/cross-arch-provenance-container-2026-11-20.md)) — one shared `python:3.12-slim` manifest-list digest, native `linux/amd64` vs qemu-emulated `linux/arm64`, produced **8/8 SHA-256-identical** declared outputs across pure-text, derived-text, `gzip -n` compressed, raw-binary, IEEE-754 float, and checksum-manifest classes (the emulated arm is stated as a caveat). Both remain report-local operational measurements. A **governed pre-sign-off** campaign now exists ([`cross-arch-provenance-governed-2026-11-27.md`](docs/superpowers/audits/cross-arch-provenance-governed-2026-11-27.md); campaign #1166, filed as #1397): PR-06 §C4 amendment 6 froze `τ_ARCH = 0.80` and `n_min = 3` before data collection, with an exact Clopper-Pearson 95% CI for the primary endpoint over two deterministic workflows and **24 declared artifacts in eight classes of three**, all inside one pinned multi-arch manifest-list digest. The arms are **native x86_64** (`tx-ubuntu`) and **native aarch64** (Apple Silicon Docker Desktop `linux/arm64` VM, no qemu); an excluded `uname -m` negative control differed (`aarch64` vs `x86_64`), so the harness is shown able to fail. The measured result was **24/24 artifacts SHA-256 identical** (100%, exact 95% CI [85.75%, 100%]), all eight classes architecture-stable, category **POSITIVE (pre-sign-off)** under the frozen rule. A post-hoc effective-unit sensitivity (epic #1445 L2a; post-hoc, no change to the frozen decision) puts that interval in context: the 24 artifacts come from 2 workflows and 8 classes, and the all-identical exact 95% lower bound is 0.158 at workflow level and 0.631 at class level, both below `τ_ARCH = 0.80`; the POSITIVE therefore depends on the pre-registered artifact-level unit, and the interval describes this fixed corpus rather than population precision ([sensitivity](docs/superpowers/audits/data/crossarch-1397/crossarch-sensitivity.json)). The claim is bounded to this corpus, these tool versions, and these classes; PR-05 independent reviewer sign-off remains PENDING, so this is a governed pre-sign-off measurement (PR-05 §2, amendment 11), not a confirmatory result and not publication-ready, and it does not establish bitwise reproducibility for arbitrary tools or workflows.
**Maturity & evidence.** None of this is peer-reviewed evidence. BioTypes check declared contracts, not biological truth; generation is engine-validated; diagnosis is model-authored and advisory; repair is experimental; provenance records declared-output checksums plus configuration and environment fingerprints — it does not by itself establish bitwise reproducibility across architectures. Per-capability maturity labels live in the [Vision](docs/guide/src/vision.md) page and [ROADMAP Phase 12](ROADMAP.md#phase-12-research-program-toward-industrial-and-publication-grade-workflow-science).

## Design Principles

oxo-flow rests on six architectural pillars:

1. **DAG as Pure Declarative Data** — A workflow is mathematically a directed acyclic graph of pure data transformations, not an imperative script. All dependencies, wildcards, environments, and resource requirements are declared statically in `.oxoflow` TOML and validated before any job starts.
2. **Content-Addressed Evidence over File Timestamps** — Reproduction requires evidence, not a timestamp convention. oxo-flow anchors checkpoint state on content evidence — SHA-256 output checksums (recorded with `--provenance`), configuration fingerprints, content-addressable environment hashes, and protected data tree audits (`protected_data_trees`); recorded checksums take precedence, with `mtime` demoted to a bounded fallback. This detects declared state changes but does not by itself prove biological correctness or bitwise reproducibility across all tools.
3. **Hard Physical Boundaries & Resource Guards** — Real-world bioinformatics computation is constrained by physical limits: CPUs, GPUs, RAM, and finite disk volumes. oxo-flow enforces CPU and memory limits as first-class scheduling constraints, validates declared GPU/disk requirements, isolates scratch spaces via `tmp_dir`, and guards runs against out-of-space aborts through a multi-stage runtime disk-pressure ladder (Normal → Reclaim → Hold → Abort).
4. **Environment Isolation** — Every rule names its execution environment across 8 supported backends (conda, mamba, pixi, docker, singularity, venv, system, modules), with optional content-addressable deduplication. Environment isolation reduces tool conflicts; it is not a complete host or tenant security boundary.
5. **Rust-Native Performance & Safety** — Zero-cost abstractions, fearless concurrency with Tokio, and `#![forbid(unsafe_code)]` in every workspace crate keep orchestration in native code with no Python interpreter or JVM to boot. No absolute startup-time or memory footprint is claimed: reproducible benchmarks and their documented limits live in [`BENCHMARKS.md`](crates/oxo-flow-core/benches/BENCHMARKS.md) and [`benches/comparative/`](benches/comparative/README.md), and deployment startup/memory should be measured on the target hardware (see [Deployment Modes](docs/guide/src/how-to/deploy-modes.md#performance)).
6. **AI as an Architectural Citizen** — AI assistance is integrated into the engine's feedback loop through machine-readable errors, canonical TOML synthesis, domain diagnostics, and the multi-agent Scientist Team. Generation output is engine-validated; diagnosis is model-authored and advisory. Repair is experimental: a proposed patch requires independent semantic verification and a successful rerun before it can be called fixed.

## Workflow Gallery

Learn oxo-flow incrementally with curated, validated example workflows — from a one-rule hello-world to reference-scale pipelines. Every workflow passes `oxo-flow validate` and is tested in CI. See the [Workflow Gallery](https://traitome.github.io/oxo-flow/latest/gallery/) for the full catalog with detailed explanations, DAG visualizations, and CLI output.

## Quick Start

### Install from pre-built binaries

Download the latest release for your platform from [GitHub Releases](https://github.com/Traitome/oxo-flow/releases):

```bash
# Linux (x86_64)
curl -LO https://github.com/Traitome/oxo-flow/releases/latest/download/oxo-flow-latest-x86_64-unknown-linux-gnu.tar.gz
tar xzf oxo-flow-latest-x86_64-unknown-linux-gnu.tar.gz
sudo mv oxo-flow /usr/local/bin/

# macOS (Apple Silicon)
curl -LO https://github.com/Traitome/oxo-flow/releases/latest/download/oxo-flow-latest-aarch64-apple-darwin.tar.gz
tar xzf oxo-flow-latest-aarch64-apple-darwin.tar.gz
sudo mv oxo-flow /usr/local/bin/
```

### Install with cargo

```bash
cargo install oxo-flow-cli
```

### Install with Conda

```bash
conda install -c bioconda oxo-flow-cli
```

> **Version caveat** — the bioconda recipe can lag a freshly cut release
> while the bot recipe update lands. Check `conda search -c bioconda
> oxo-flow-cli` for the currently delivered version; if it is behind the
> release notes you need, install from the pre-built binaries above or
> `cargo install oxo-flow-cli` (crates.io).

### Run with Docker

Pre-built images are published to GitHub Container Registry on every release (and every push to `main`). Release images are multi-arch (`linux/amd64` + `linux/arm64`, so Apple silicon and ARM servers pull a native image). `:latest` moves only after the release image passes a health smoke test; a rolling `:<major.minor>` tag (e.g. `:0.32`) tracks the newest patch of each minor line, and `:main` is a multi-arch dev build from source:

```bash
# Web UI at http://localhost:3000 (CLI is inside the same image)
docker run -d --name oxo-flow -p 3000:3000 ghcr.io/traitome/oxo-flow:latest

# Pin a release (or track a minor line)
docker run -d -p 3000:3000 ghcr.io/traitome/oxo-flow:0.32.0
docker run -d -p 3000:3000 ghcr.io/traitome/oxo-flow:0.32

# CLI one-shot usage (workflow files mounted from the host)
docker run --rm -v "$PWD:/work" -w /work ghcr.io/traitome/oxo-flow:latest \
  oxo-flow run my-pipeline.oxoflow
```

Health endpoint: `GET /api/health` returns `"status":"ok"` when the database is reachable.

Container configuration is env-only: the image sets `OXO_FLOW_MODE=team`, `OXO_FLOW_HOST=0.0.0.0`, and `OXO_FLOW_PORT=3000` as defaults, and the CMD carries no CLI flags — so `docker run -e OXO_FLOW_PORT=9090 …` changes the actual bind port (the built-in healthcheck follows it). Personal mode inside a container needs `--network host` instead of published ports, because personal mode always binds loopback (`docker run --network host -e OXO_FLOW_MODE=personal …`); see [Deployment Modes](docs/guide/src/how-to/deploy-modes.md). Note the published image is built **without** the `postgres` compile feature: pointing `DATABASE_URL` at a `postgres://` URL makes the container exit at startup (see the docker-compose.yml comment for how to build a feature-enabled image).

### Build from source

```bash
git clone https://github.com/Traitome/oxo-flow.git
cd oxo-flow
cargo build --release --workspace

# Build the web SPA so `oxo-flow serve` has assets to serve
# (the committed index.html references gitignored build output):
make frontend-build   # or: cd frontend && npm install && npm run build

# Install the CLI to your local cargo bin directory:
cargo install --path crates/oxo-flow-cli

# Binaries are in target/release/
# - oxo-flow        (CLI, includes `oxo-flow serve` for web UI)
# - oxo-flow-web    (Standalone web server)
```

Skipping the frontend build is safe: `oxo-flow serve` detects the missing
SPA assets and shows an actionable "SPA not built" page instead of a blank
screen.

### First workflow

```bash
# Create a new pipeline project (creates my-pipeline/ directory and my-pipeline.oxoflow)
oxo-flow init my-pipeline
cd my-pipeline

# Validate the workflow
oxo-flow validate my-pipeline.oxoflow

# Preview execution plan
oxo-flow dry-run my-pipeline.oxoflow

# Execute with 8 parallel jobs
oxo-flow run my-pipeline.oxoflow -j 8

# Visualize the DAG (use -f dot for Graphviz DOT output)
oxo-flow graph my-pipeline.oxoflow -f dot > dag.dot
dot -Tpng dag.dot -o dag.png

# Export a transit-map-style diagram via nf-metro
oxo-flow graph my-pipeline.oxoflow -f metro -o pipeline.mmd
# Render locally (requires nf-metro) or paste the .mmd content into the
# online playground: https://seqeralabs.github.io/nf-metro/latest/playground/
nf-metro render pipeline.mmd -o pipeline.svg

# Generate an HTML report
oxo-flow report my-pipeline.oxoflow -f html -o report.html
```

## Cluster / HPC

oxo-flow supports job submission to HPC and cloud batch schedulers including SLURM, PBS/PBS Pro, SGE/UGE, LSF, Kubernetes, AWS Batch, GCP Batch, and Tencent Batch. The `oxo-flow cluster` subcommand manages the full submission lifecycle.

```bash
# Submit a workflow to a SLURM cluster
oxo-flow cluster submit workflow.oxoflow --backend slurm --queue short -o jobs/

# Per-instance status for a `run --profile` deployment (newest run dir by default)
oxo-flow cluster status
oxo-flow cluster status --run-dir .oxo-flow/runs/2026-01-01T12-00-00-000 --json

# Raw scheduler view (no ids: lists the user's jobs; --backend optional)
oxo-flow cluster status --all
oxo-flow cluster status --backend slurm <job-id>

# Logs for an id or rule instance: captured output, then accounting, then scontrol
oxo-flow cluster logs <job-id-or-instance> --tail 50

# Cancel a submitted job
oxo-flow cluster cancel --backend slurm <job-id>
```

**Supported backends:** `slurm`, `pbs`, `sge`, `lsf`, `kubernetes`/`k8s`, `aws-batch`, `gcp-batch`, `tencent-batch`. Cluster submissions are configured inline via `oxo-flow cluster submit` flags.

`run --profile <name>` is the everyday cluster path: jobs submit as native scheduler arrays, terminal verdicts fold into the checkpoint as each job settles (a crashed driver loses no completion state), and a restarted run re-queues interrupted rules instead of trusting their partially written outputs. `[engine] dispatch_order = "sample"` orders equal-priority ties by sample so each sample's stages run adjacent instead of in global phases (priority aging still applies). See [Running on a cluster](docs/guide/src/how-to/run-on-cluster.md).

Workflows can also carry reusable config supplements (e.g. per-cluster thread
and memory defaults) in `profiles/<NAME>.toml` next to the workflow:

```bash
# Run a workflow with a config supplement profile
oxo-flow run workflow.oxoflow --profile slurm
```

## Workflow Format (`.oxoflow`)

oxo-flow uses a TOML-based workflow format that is human-readable, composable, and declarative:

```toml
[workflow]
name = "variant-calling"
version = "1.0.0"

[config]
reference = "/data/ref/GRCh38.fa"

[[rules]]
name = "fastp"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["trimmed/{sample}_R1.fastq.gz", "trimmed/{sample}_R2.fastq.gz"]
threads = 8
shell = "fastp -i {input[0]} -I {input[1]} -o {output[0]} -O {output[1]}"

[rules.environment]
conda = "envs/fastp.yaml"

[[rules]]
name = "bwa_align"
input = ["trimmed/{sample}_R1.fastq.gz", "trimmed/{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
threads = 16
memory = "32G"
shell = "bwa-mem2 mem -t {threads} {config.reference} {input[0]} {input[1]} | samtools sort -o {output[0]}"

[rules.environment]
docker = "biocontainers/bwa-mem2:2.2.1"
```

Wildcards like `{sample}` expand automatically via input file discovery. Features include reference directory conventions, environment groups, optional rules, and directory inputs. See the full [Workflow Format Specification](https://traitome.github.io/oxo-flow/latest/reference/workflow-format/) for details.

## Editor Support (VS Code)

The first-party **oxo-flow Pipeline** extension (`traitome.oxo-flow`) makes VS Code a full `.oxoflow` IDE — and it is released in lockstep with the engine (VSIX with checksum attached to every GitHub release):

> **Note** — the extension is published to both marketplaces: [Open VSX](https://open-vsx.org/extension/traitome/oxo-flow) (searched by default by VSCodium, Cursor, Windsurf and most forks) and the [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=traitome.oxo-flow) (stock VS Code, live since v0.31.0). Install from either, or grab the release VSIX offline:

```bash
codium --install-extension traitome.oxo-flow              # Open VSX (forks)
code --install-extension oxo-flow-vscode-v<version>.vsix  # offline VSIX (any VS Code)
```

It provides `[[rules]]`-aware syntax highlighting (wildcards and `{input[0]}` placeholders), completion and hover docs generated from the canonical workflow JSON Schema, background `validate`/`lint` diagnostics anchored to the failing rule, canonical formatting, and one-click run / dry-run / graph / resume / AI-generate commands. See the [VS Code Extension](https://traitome.github.io/oxo-flow/latest/reference/vscode-extension/) reference, or [Editor Setup](https://traitome.github.io/oxo-flow/latest/how-to/editor-setup/) for other editors (Zed, Helix, Neovim, JetBrains, …).

## CLI Commands

The `oxo-flow` binary provides **40 subcommands** covering the complete workflow lifecycle. See the full [CLI Reference](https://traitome.github.io/oxo-flow/latest/commands/run/) for details.

| Category | Commands |
|----------|----------|
| **Execution** | `run`, `resume`, `dry-run` (alias `plan`), `test`, `batch` |
| **Development** | `init`, `agent-docs`, `validate`, `format`, `lint`, `debug`, `template`, `import`, `export-dsl` |
| **Inspection** | `graph`, `info`, `report`, `status`, `wait`, `config`, `diff`, `provenance`, `lock`, `audit`, `schema`, `verify-data`, `diagnostics` |
| **Knowledge** | `knowledge` (embedded Bioconda / nf-core / skills query) |
| **Environment** | `env`, `runs`, `export`, `clean`, `touch` |
| **Deployment** | `serve`, `cluster`, `publish`, `pull` |
| **AI & System** | `ai`, `completions`, `license` |

`oxo-flow config stats` (alias `oxo-flow config check`) summarizes a workflow's configuration.

See the full [CLI Reference](https://traitome.github.io/oxo-flow/latest/commands/run/) for detailed usage of each subcommand.

## Web API

The `oxo-flow serve` command starts an [axum](https://github.com/tokio-rs/axum)-powered REST server with **100+ documented operations** across 9 domains (workflow, execution, dag, AI, auth, collaboration, observability, chat, clusters). Full API reference at the [Web API reference](https://traitome.github.io/oxo-flow/latest/reference/web-api/) (`GET /api/openapi.json` serves the live OpenAPI 3.1 spec).

## Architecture & Workspace Layout

oxo-flow is organized as a Cargo workspace with four crates, plus a fifth
(`oxo-flow-desktop`) that lives in `crates/` but is excluded from the
workspace so headless builds never need GUI toolchains:

```
oxo-flow/
├── crates/
│   ├── oxo-flow-core/     # Core library: DAG engine, executor, environment mgmt,
│   │                      # config parsing, scheduler, wildcard expansion, reporting
│   ├── oxo-flow-ai/       # AI companion: provider abstraction, skill system, agents
│   ├── oxo-flow-cli/      # CLI binary ("oxo-flow") — Clap-based, 40 subcommands
│   ├── oxo-flow-web/      # Web server ("oxo-flow-web") — axum REST API + frontend
│   └── oxo-flow-desktop/  # Native desktop shell ("oxo-flow-desktop", wry + tao) —
│                          # excluded from the workspace (own Cargo.toml)
├── editors/
│   └── vscode/            # First-party VS Code IDE extension (traitome.oxo-flow)
├── frontend/              # Modern React 19 + TypeScript + Vite web workspace
├── examples/              # Example .oxoflow workflows
├── tests/                 # Integration tests
└── docs/                  # Documentation (MkDocs)
```

| Crate | Type | Binary | License |
|-------|------|--------|---------|
| `oxo-flow-core` | Library | — | Apache-2.0 |
| `oxo-flow-ai` | Library | — | Apache-2.0 |
| `oxo-flow-cli` | Binary | `oxo-flow` | Apache-2.0 |
| `oxo-flow-web` | Binary | `oxo-flow-web` | Dual Academic / Commercial |
| `oxo-flow-desktop` | Binary | `oxo-flow-desktop` | Apache-2.0 |

### Key modules

| Module | Crate | Responsibility |
|--------|-------|----------------|
| `dag.rs` | core | DAG construction, validation, topological sort |
| `executor/` | core | Task execution (local, cluster, cloud), checkpointing, staging |
| `environment.rs` | core | Environment management (conda, mamba, pixi, docker, singularity, venv, system, modules) |
| `config/` | core | Workflow configuration and `.oxoflow` file parsing |
| `rule.rs` | core | Rule/step definitions with inputs, outputs, shell, resources |
| `scheduler.rs` | core | Job scheduling with resource constraints |
| `wildcard.rs` | core | Wildcard pattern expansion (`{sample}`, `{chr}`, etc.) |
| `report.rs` | core | Modular report generation (HTML, JSON, PDF via wkhtmltopdf) |
| `format.rs` | core | Workflow formatting and linting |
| `diagnostics.rs` | core | 31 failure-pattern diagnostics over stderr signatures and exit codes |
| `plugin.rs` | core | Plugin manifests with keyed-integrity checks (tamper detection, not an adversarial signature); a plugin runtime is future work — the workflow-level `[plugins]` section is parsed but inert |
| `ai_provider.rs` | web | Multi-provider AI abstraction (Claude, OpenAI, DeepSeek, Ollama) |
| `domains/ai/` | web | AI translation, chat SSE streaming, agent orchestration |
| `domains/execution/` | web | Run lifecycle, diagnostics, pause/resume, retry |
| `domains/workflow/` | web | Pipeline CRUD, validation, DAG building, templating |
| `provider.rs` | ai | Multi-provider AI client abstraction with auto-detection |
| `skill.rs` | ai | Skill registry and discovery system |
| `agent/` | ai | Agent orchestration and tool-calling framework |
| `mcp.rs` | ai | MCP (Model Context Protocol) server integration |

## Three-Mode Deployment

`oxo-flow serve` starts the web interface with an embedded REST API and React SPA. Run it without arguments for local experimentation:

```bash
# Mode 1: Personal workstation (default) — SQLite, localhost:8080, no auth
oxo-flow serve
# → Open http://127.0.0.1:8080 in your browser

# Mode 2: Team server — multi-user (env-var passwords + optional ORCID/GitHub OAuth2)
oxo-flow serve --mode team --host 0.0.0.0

# Mode 3: HPC submit panel — the scheduler (SLURM/PBS/SGE/LSF) is probed at
#   startup when the server itself runs on a cluster login node
oxo-flow serve --mode hpc
```

Serve flags: `--mode` (`personal` | `team` | `hpc`), `--host` (default
`127.0.0.1`), `-p`/`--port` (default `8080`), `--base-path`, and `--open`
(open the browser on startup). Each flag also has an `OXO_FLOW_*`
environment-variable form, plus a platform config file layer — see
[Deployment Modes](docs/guide/src/how-to/deploy-modes.md).

**PostgreSQL:** both `oxo-flow serve` and the standalone `oxo-flow-web`
binary read the `DATABASE_URL` environment variable — a `postgres://` URL
(on a build with the `postgres` feature) enables the PostgreSQL backend for
storage-backed web domains; the default (`sqlite://oxo-flow.db` in the
working directory) stays SQLite. Note that the published Docker image is
built WITHOUT the `postgres` feature — rebuild with
`cargo build --features postgres` to enable it. Run execution and lifecycle
bookkeeping route through the unified `StorageBackend` trait. A 2026-11-26
campaign measured two instances on one host and in separate Linux network
namespaces, full/asymmetric partitions, connection exhaustion, clean and
`SIGKILL` crash restarts, per-user quota isolation, and owner-lease
reconciliation of a killed web process
([evidence](docs/superpowers/audits/postgres-two-instance-2026-11-26.md)).
Separate physical hosts, production scale, per-query network timeouts,
database media corruption, and cross-host clock skew remain unproven; do
not treat the trait implementation or this single-host campaign as
production-parity evidence.

## Documentation

Full documentation is available at **[traitome.github.io/oxo-flow/latest/](https://traitome.github.io/oxo-flow/latest/)**.

### 📖 Documentation Quick Links

| If you are... | Recommended Start |
|---|---|
| **New to oxo-flow** | [Quick Start](https://traitome.github.io/oxo-flow/latest/tutorials/quickstart/) · [First Workflow](https://traitome.github.io/oxo-flow/latest/tutorials/first-workflow/) |
| **A Bioinformatician** | [Workflow Gallery](https://traitome.github.io/oxo-flow/latest/gallery/) |
| **A Pipeline Engineer** | [Workflow Format Specification](https://traitome.github.io/oxo-flow/latest/reference/workflow-format/) · [CLI Reference](https://traitome.github.io/oxo-flow/latest/commands/run/) |
| **A DevOps/Cloud Admin** | [Environment Management](https://traitome.github.io/oxo-flow/latest/tutorials/environment-management/) · [Running on Cluster](https://traitome.github.io/oxo-flow/latest/how-to/run-on-cluster/) |
| **A Bioinformatics Core** | [Workflow Gallery](https://traitome.github.io/oxo-flow/latest/gallery/) · [Environment Management](https://traitome.github.io/oxo-flow/latest/tutorials/environment-management/) |

MkDocs source lives under [`docs/guide/src/`](docs/guide/src/).

## Development

```bash
# Build all workspace crates
cargo build --workspace

# Run all tests (unit + integration)
cargo test --workspace

# Run the full CI suite (fmt + clippy + unwrap-tripwire + build + test + schema-drift + skill-drift + version-check + audit + deny + aws-legacy-tripwire + issue-id-tripwire + npmmirror-tripwire + truthset-stamp + claims-check + secrets + docs + docs-lint + frontend-lint + eval-tests + eval-lint + provenance-check + reports-regen + bench-docs-check + extension-test)
make ci

# Individual CI steps
cargo fmt -- --check                             # Check formatting
cargo clippy --workspace --all-targets -- -D warnings  # Lint (zero warnings)
cargo build --workspace                          # Compile
cargo test --workspace                           # Test

# Format code
cargo fmt
```

> A bare `cargo build` at the repo root builds only the root `oxo-flow`
> library package (the integration-test crate) — not the CLI or web
> binaries. Pass `--workspace` whenever you want `target/*/oxo-flow` and
> `target/*/oxo-flow-web`.

### Tech stack

| Component | Technology |
|-----------|------------|
| Language | Rust (2024 edition) |
| Async runtime | [tokio](https://tokio.rs/) |
| CLI framework | [clap](https://github.com/clap-rs/clap) (derive) |
| Web framework | [axum](https://github.com/tokio-rs/axum) |
| Serialization | [serde](https://serde.rs/) + TOML |
| Graph library | [petgraph](https://github.com/petgraph/petgraph) |
| Templating | [tera](https://github.com/Keats/tera) |
| Error handling | [thiserror](https://github.com/dtolnay/thiserror) (lib) / [anyhow](https://github.com/dtolnay/anyhow) (bin) |
| Logging | [tracing](https://github.com/tokio-rs/tracing) |

## License

This project uses a **split licensing model**:

| Crate | License | Details |
|-------|---------|---------|
| `oxo-flow-core` | [Apache-2.0](LICENSE) | Free and open-source |
| `oxo-flow-ai` | [Apache-2.0](LICENSE) | Free and open-source |
| `oxo-flow-cli` | [Apache-2.0](LICENSE) | Free and open-source |
| `oxo-flow-web` | [Academic](LICENSE-ACADEMIC) / [Commercial](LICENSE-COMMERCIAL) | Free for academic and non-commercial use; commercial use requires a separate license |

The core library, AI companion, and CLI are licensed under the **Apache License 2.0** — you are free to use, modify, and distribute them without restriction.

The **web interface** (`oxo-flow-web`) is available under a **dual license**: free for academic and non-commercial use under the Academic License, and requiring a commercial license for commercial deployments. See [LICENSE-ACADEMIC](LICENSE-ACADEMIC) and [LICENSE-COMMERCIAL](LICENSE-COMMERCIAL) for details.

## Contributing

Contributions are welcome! Please see:

- [CONTRIBUTING.md](CONTRIBUTING.md) — Contribution guidelines
- [ROADMAP.md](ROADMAP.md) — Project roadmap and areas where help is needed
- [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) — Community standards
- [GOVERNANCE.md](GOVERNANCE.md) — Project governance and decision-making
- [SECURITY.md](SECURITY.md) — Security vulnerability reporting

Before submitting a PR, ensure all checks pass:

```bash
make ci
```

## Citing

If you use oxo-flow in academic research, please cite:

> **Shixiang Wang**, *oxo-flow: compiled, memory-safe bioinformatics workflow orchestration*, bioRxiv, 2026, [https://doi.org/10.64898/2026.06.11.731578](https://doi.org/10.64898/2026.06.11.731578)
>
> Jia Ding, Yun Peng, Ruochen Wei, Boquan Wang, Jian-Guo Zhou, **Shixiang Wang**, *BLIT: an R package for seamless integration of command-line bioinformatics tool universe*, Bioinformatics Advances, Volume 6, Issue 1, 2026, vbag088, [https://doi.org/10.1093/bioadv/vbag088](https://doi.org/10.1093/bioadv/vbag088)

## Community

- **Bug reports** — [GitHub Issues](https://github.com/Traitome/oxo-flow/issues) (use [bug report template](.github/ISSUE_TEMPLATE/bug_report.md))
- **Feature requests** — [GitHub Issues](https://github.com/Traitome/oxo-flow/issues) (use [feature request template](.github/ISSUE_TEMPLATE/feature_request.md))
- **Documentation** — [traitome.github.io/oxo-flow/latest/](https://traitome.github.io/oxo-flow/latest/)
- **Questions** — [Ask DeepWiki](https://deepwiki.com/Traitome/oxo-flow)

### 🧪 Real-World Feedback

oxo-flow aims to work reliably across diverse computing environments — laptops, HPC clusters, GPU nodes. We cannot replicate every deployment scenario in CI. If you use oxo-flow, please share your experience (success or failure) as a [GitHub Issue](https://github.com/Traitome/oxo-flow/issues) with the prefix `[Real-World Testing]`. Your feedback directly shapes our priorities.

## Additional Resources

- [LIMITATIONS.md](LIMITATIONS.md) — Known limitations and constraints
- [REPRODUCIBILITY.md](REPRODUCIBILITY.md) — Reproducibility controls, provenance, and evidence boundaries
- [RELEASING.md](RELEASING.md) — Release process and versioning policy
- [TRADEMARK.md](TRADEMARK.md) — Trademark usage guidelines
- [docs/CHANGE_CONTROL.md](docs/CHANGE_CONTROL.md) — Change control for regulated environments
- [docs/VALIDATION_PROTOCOL.md](docs/VALIDATION_PROTOCOL.md) — IQ/OQ/PQ validation protocol

---

<div align="center">

**Built with 🧬 by [Traitome](https://github.com/Traitome)**

</div>

---

## Contributors

Thanks goes to these wonderful people:

<a href="https://github.com/ShixiangWang"><img src="https://github.com/ShixiangWang.png" width="50" height="50" alt="Shixiang Wang" title="Shixiang Wang (王诗翔)" style="border-radius:50%"/></a>
<a href="https://github.com/andrewbudge"><img src="https://github.com/andrewbudge.png" width="50" height="50" alt="Andrew Budge" title="Andrew Budge" style="border-radius:50%"/></a>
<a href="https://github.com/mugpeng"><img src="https://github.com/mugpeng.png" width="50" height="50" alt="Peng" title="Peng" style="border-radius:50%"/></a>

> Run `make contributors` to refresh the contributor list from git history.
