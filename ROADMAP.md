# oxo-flow Roadmap

> **Mission**: Build a Rust-native bioinformatics pipeline engine with a reproducibility-first design,
> reporting designed for clinical rigor, environment management, and a full-featured web interface.
>
> Licensing is per crate: the core, AI, CLI, and desktop components are
> Apache-2.0; the web crate uses separate Academic/Commercial terms. See the
> licensing table in README.md.
>
> **Roadmap status**: Phases 1–11 preserve historical implementation milestones. A checked item
> records that work landed; it is not evidence that the current security, release, scientific, or
> user-experience gate has passed. The audit ledger linked from Phase 12 is authoritative for
> maturity and release blockers.
>
> **Phase 1–11 fact-check (2026-12-10)**: stale counts and claims were corrected against the
> current tree; prefer the Phase 12 ledger for current maturity.

---

## Role-Based Evaluation Synthesis

The following evaluation is a role-based design review: the 30 roles are analytical
lenses, not evidence that 30 independent domain experts reviewed or validated the
implementation. The table records recommendations and hypotheses that must be tested
against code, users, and domain truth sets.

### Role-Based Review Summary

| # | Role | Key Recommendation |
|---|------|--------------------|
| 1 | Bioinformatics Expert | Prioritize wildcard compatibility and file-based dependency resolution |
| 2 | Tumor Bioinformatics Expert | The pipeline must support tumor-only, normal-only, and paired modes with clinical annotations |
| 3 | Clinical Oncologist | Reports must include variant classification (ACMG/AMP), drug annotations, and trial matching |
| 4 | Software Engineer | Modular crate architecture with clean trait abstractions enables long-term maintainability |
| 5 | Workflow Engine Expert | DAG engine must handle dynamic rule expansion from wildcards before execution |
| 6 | Software Architect | Trait-based environment backend abstraction allows pluggable execution without core changes |
| 7 | CLI Developer | Clap derive macros with subcommands, shell completion, and colored output for UX excellence |
| 8 | Web Developer | Axum REST API with typed endpoints; separate frontend from backend for flexibility |
| 9 | DevOps Engineer | Container packaging must support multi-stage Docker builds and Singularity for HPC |
| 10 | Performance Engineer | Tokio async runtime with semaphore-based concurrency; resource-aware scheduling prevents OOM |
| 11 | QA Engineer | >80% test coverage; integration tests for CLI, core library, and web API |
| 12 | Security Expert | Input sanitization for shell commands; no secret leakage in reports or logs |
| 13 | Clinical Report Expert | Modular report sections with HTML/JSON output; HL7/FHIR compatibility for EHR integration |
| 14 | Reproducibility Expert | Lock files, container pinning, and deterministic execution make declared inputs auditable and reduce drift; bitwise reproducibility requires runtime attestation (see `REPRODUCIBILITY.md`) |
| 15 | HPC Systems Admin | SLURM/PBS executor backends with resource declarations (CPU, memory, GPU, wall-time) |
| 16 | Conda/Package Manager Expert | Conda env creation from YAML specs; pixi and venv for Python-only tools |
| 17 | Docker/Container Expert | Automatic bind mount detection; image caching; multi-stage builds for smaller images |
| 18 | Documentation Expert | MkDocs user guide, rustdoc API docs, workflow gallery, migration guides |
| 19 | UX Designer | Clear error messages, progress bars, colored output, and helpful --help text |
| 20 | Data Scientist | Template-based report generation with Tera; interactive plots via embedded JavaScript |
| 21 | Regulatory Affairs Specialist | Audit trails must be tamper-evident; pipeline runs need immutable logs for FDA 21 CFR Part 11 |
| 22 | Single-Cell Bioinformatician | Must handle millions of cells efficiently; scatter-gather with chunked processing essential |
| 23 | Database Engineer | SQLite for persistence is appropriate at current scale; design schema for future migration |
| 24 | Rust Performance Engineer | Avoid unnecessary clones; use zero-copy parsing; pre-allocate buffers in hot paths |
| 25 | MLOps Engineer | Pipeline artifacts need versioning and lineage tracking for model reproducibility |
| 26 | Clinical Laboratory Director | Turnaround time matters; parallel execution of independent samples is critical for clinical throughput |
| 27 | Open-Source Community Manager | Clear CONTRIBUTING.md, responsive issue triage, and semantic versioning build trust |
| 28 | Accessibility Engineer | CLI output should support screen readers; web UI needs WCAG 2.1 AA compliance |
| 29 | Financial Analyst | Cost tracking per rule enables budget-aware scheduling; resource waste should be minimized |
| 30 | Educator/Trainer | Progressive learning path from simple to complex workflows; gallery examples are key |

### Consensus Design Decisions

1. **Environment trait with async support** — `EnvironmentBackend` trait provides detect/create/activate/run interface; resolver selects backend per rule
2. **Resource-aware scheduler** — Track CPU and memory availability (plus declared `[resource_groups]` pools); only dispatch jobs when those resources are available. GPU requests map to cluster scheduler directives and are metadata-only locally unless the run opts into a capacity pool (`--max-gpus`/`OXO_FLOW_MAX_GPUS`) with best-effort device pinning (see the workflow-format reference)
3. **Template-based reporting** — Tera engine for HTML reports with CSS styling; JSON for programmatic access
4. **REST API design** — CRUD for workflows, runs, reports; SSE for real-time execution monitoring
5. **Container-first packaging** — Generate Dockerfile/Singularity definitions from workflow specs automatically
6. **Reference pipeline** — A clinical tumor variant calling workflow is used as a worked example; it did not validate the entire engine stack

---

## Architecture Overview

### Design Principles

1. **DAG is the fundamental abstraction** — Every bioinformatics workflow is a directed acyclic graph of tasks. The engine must natively construct, validate, optimize, and execute DAGs with maximum parallelism.
2. **Environment isolation is non-negotiable** — Bioinformatics tools have conflicting dependencies. Each task must run in its own isolated environment (conda, mamba, pixi, docker, singularity, venv, modules, system).
3. **Reproducibility through determinism** — Given the same inputs, configuration, and environment specifications, the pipeline should produce identical outputs. Lock files, checksums, and container pinning make declared inputs checkable and reduce drift; they are evidence of declared state, not a proof of bitwise reproducibility (see `REPRODUCIBILITY.md`).
4. **Inverse design** — Start from what the user needs (clinical report) and work backward to determine what data, tools, and steps are required. The engine supports both forward (input→output) and reverse (output→input) dependency resolution.
5. **Performance through Rust** — Zero-cost abstractions, fearless concurrency, and efficient memory management make Rust ideal for orchestrating thousands of concurrent bioinformatics tasks.
6. **Clinical rigor by design** — Reports must be accurate, traceable, and auditable. Every step should log its provenance, inputs, outputs, environment identity, and execution environment; runtime software-version attestation is a documented boundary, not an implemented guarantee (see `REPRODUCIBILITY.md`). Clinical qualification requires separate evidence and is not implied by these design goals.

### System Architecture

```
┌──────────────────────────────────────────────────────┐
│                     oxo-flow CLI                     │
│  (run | dry-run | validate | graph | report | env |  │
│   export | serve | init | status | clean | config)   │
├──────────────────────────────────────────────────────┤
│                     oxo-flow Web                     │
│  (REST API + Web UI for visual workflow editing,     │
│   monitoring, report viewing)                        │
├──────────────────────────────────────────────────────┤
│                oxo-flow Core Library                 │
│  ┌──────────┐ ┌───────────┐ ┌───────────────┐        │
│  │   DAG    │ │ Executor  │ │  Environment  │        │
│  │  Engine  │ │  (local/  │ │    Manager    │        │
│  │          │ │ cluster/  │ │ (conda/pixi/  │        │
│  │          │ │  cloud)   │ │ docker/sing.) │        │
│  └──────────┘ └───────────┘ └───────────────┘        │
│  ┌──────────┐ ┌───────────┐ ┌───────────────┐        │
│  │ Wildcard │ │ Scheduler │ │   Reporter    │        │
│  │  Engine  │ │ (resource │ │  (HTML/JSON)  │        │
│  │          │ │  aware)   │ │               │        │
│  └──────────┘ └───────────┘ └───────────────┘        │
│  ┌──────────┐ ┌───────────┐ ┌───────────────┐        │
│  │  Config  │ │ Container │ │     Rule      │        │
│  │  Parser  │ │ Packager  │ │  Definitions  │        │
│  └──────────┘ └───────────┘ └───────────────┘        │
└──────────────────────────────────────────────────────┘
```

### .oxoflow File Format Specification

The `.oxoflow` format is TOML-based, designed for readability and composability:

```toml
[workflow]
name = "experiment-variant-calling"
version = "1.0.0"
description = "End-to-end variant calling pipeline"
author = "Traitome"
sample_pattern = "raw/{sample}_R1.fastq.gz"

[config]
samples = "samples.csv"
reference = "GRCh38"
threads_max = 64
memory_max = "256G"

[defaults]
threads = 4
memory = "8G"

[[rules]]
name = "fastp_trim"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["trimmed/{sample}_R1.fastq.gz", "trimmed/{sample}_R2.fastq.gz", "qc/{sample}_fastp.json"]
environment = { conda = "envs/fastp.yaml" }
shell = """
fastp -i {input[0]} -I {input[1]} \
      -o {output[0]} -O {output[1]} \
      --json {output[2]} --thread {threads}
"""
[rules.resources]
threads = 8
memory = "16G"

[[rules]]
name = "bwa_mem2_align"
input = ["trimmed/{sample}_R1.fastq.gz", "trimmed/{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.sorted.bam"]
environment = { singularity = "docker://biocontainers/bwa-mem2:2.2.1" }
shell = """
bwa-mem2 mem -t {threads} {config.reference} {input[0]} {input[1]} \
  | samtools sort -@ 4 -o {output[0]}
"""
[rules.resources]
threads = 16
memory = "32G"
```

---

## Phase 1: Foundation

**Goal**: Core library with DAG engine, basic execution, and CLI skeleton.

### Milestone 1.1: Project Setup

- [x] Cargo workspace with multi-crate layout
- [x] CI/CD pipeline (GitHub Actions: fmt, clippy, build, test)
- [x] Per-crate licensing (Apache-2.0 for core/AI/CLI/desktop; the web crate under Academic/Commercial terms)
- [x] copilot-instructions.md
- [x] ROADMAP.md and design documentation

### Milestone 1.2: Core Data Structures

- [x] Rule definition types (inputs, outputs, shell, resources, environment)
- [x] Wildcard pattern types and basic expansion
- [x] Configuration data model (.oxoflow TOML parsing)
- [x] Unified error types with `thiserror`

### Milestone 1.3: DAG Engine

- [x] DAG construction from rule dependencies (output→input matching)
- [x] Cycle detection (Kahn's algorithm or DFS-based)
- [x] Topological sorting for execution order
- [x] DAG visualization (DOT format export)
- [x] Dry-run simulation

### Milestone 1.4: Basic Executor

- [x] Local process executor (shell command runner)
- [x] Job status tracking (pending, running, success, failed, skipped; later extended with cancelled/timed-out)
- [x] Parallel execution with configurable concurrency
- [x] Basic logging with `tracing`

### Milestone 1.5: CLI Skeleton

- [x] `oxo-flow run <workflow.oxoflow>` — execute pipeline
- [x] `oxo-flow dry-run` — simulate execution
- [x] `oxo-flow validate` — validate .oxoflow file
- [x] `oxo-flow graph` — output DAG in DOT format
- [x] `oxo-flow --version` / `--help`

---

## Phase 2: Environment Management

**Goal**: Full support for all eight environment backends: conda, mamba, pixi, docker, singularity, venv, modules, system.

### Milestone 2.1: Environment Abstraction

- [x] Environment trait with detect/setup/wrap/verify/teardown hooks
- [x] Per-rule environment configuration in .oxoflow
- [x] `EnvironmentBackend` trait with the setup/verify/wrap/teardown lifecycle (the trait is synchronous; the async executor runs the returned shell commands)
- [x] Environment resolver with priority-based backend selection

### Milestone 2.2: Conda/Pixi Support

- [x] Conda environment creation from YAML specs
- [x] Pixi environment support
- [x] Environment caching and reuse

### Milestone 2.3: Container Support

- [x] Docker execution backend with volume mounts
- [x] Singularity/Apptainer execution backend
- [x] Automatic bind mount detection
- [x] Container image reuse (`docker pull` only when the image is absent; Docker itself owns the layer cache, there is no separate image-cache manager)

### Milestone 2.4: Virtual Environment Support

- [x] Python venv creation and activation
- [x] pip requirements.txt installation
- [ ] Poetry/uv support (not implemented — venv + `pip install -r requirements.txt` is the full Python venv surface)

---

## Phase 3: Advanced Execution

**Goal**: Resource-aware scheduling, cluster execution, and checkpointing.

### Milestone 3.1: Resource-Aware Scheduler

- [x] CPU, memory, GPU, disk resource declarations (GPU declarations are scheduler directives; a local run treats them as metadata unless `--max-gpus`/`[resource_groups]` is used)
- [x] Resource pool management
- [x] Priority-based scheduling

### Milestone 3.2: Cluster Backends

- [x] SLURM executor
- [x] PBS/Torque executor
- [x] SGE executor
- [x] LSF executor

### Milestone 3.3: Execution Features

- [x] Checkpointing and resume from failure
- [x] File timestamp-based re-execution (like Make)
- [x] Benchmark collection (time, memory, CPU usage per rule)
- [ ] Shadow directories for isolation (never implemented; removed from scope)
- [x] Temporary file management

---

## Phase 4: Reporting System

**Goal**: Modular reporting designed for clinical review. Clinical
qualification requires a separate evidence and governance program.

### Milestone 4.1: Report Engine

- [x] Structured report generation from the run checkpoint (an inline Tera template renders the default report; external template files were archived in the issue #83 redesign)
- [x] HTML report output with embedded styles
- [x] JSON structured report output
- [x] Report builder pattern for composable reports

### Milestone 4.2: Report Components

- [x] Generic QC content types (`QcStatus`/`QcIndicatorGroup`) with a MultiQC-JSON rollup adapter (rule-specific coverage/quality panels remain open)
- [ ] Variant summary tables (no variant-specific section generator; generic table/metadata sections ship today)
- [x] Execution provenance section
- [x] Key-value metadata sections

### Milestone 4.3: Clinical Review Report Foundations

- [x] Clinical report foundations: a static compliance/capability section plus provenance/traceability metadata (no variant-level clinical content is generated)
- [x] Audit trail and traceability
- [x] Report metadata with timestamps and provenance

---

## Phase 5: Web Interface

**Goal**: Full-featured web UI for building, running, and monitoring pipelines.

### Milestone 5.1: REST API

- [x] Workflow CRUD endpoints (list, get, create, update, delete) plus parse/validate/format/lint/stats/diff/export/search
- [x] Run management (start, status)
- [x] Report retrieval
- [x] Environment management endpoints (removed in the v0.8 legacy-handler refactor; environment info now flows through run/report and cluster endpoints)

### Milestone 5.2: Web UI

- [x] DAG visualization endpoint
- [x] Real-time execution status
- [x] Health check and version info
- [x] Workflow validation endpoint

### Milestone 5.3: Workflow Builder

- [x] Workflow file upload and parsing
- [x] Rule listing and inspection
- [x] DAG export in DOT format
- [x] API documentation via structured responses

---

## Phase 6: Container Packaging

**Goal**: Package entire workflows into portable containers.

### Milestone 6.1: Workflow Packaging

- [x] `oxo-flow package` was folded into `oxo-flow export -f compose` (issue #76); the standalone subcommand no longer exists
- [x] Dockerfile generation from .oxoflow
- [x] Singularity definition file generation
- [x] Multi-stage build optimization
- [x] Reference data bundling options

### Milestone 6.2: Portable Execution

- [x] Self-contained container build definitions (Dockerfile/Singularity/Compose generation; the engine does not run the image build)
- [x] Label metadata for OCI compliance
- [x] Configurable base images

---

> **Note on numbering** — there is no Phase 7: that number was assigned to
> the Venus pipeline (removed from the repository in commit 287447cf), and
> the remaining phases keep their original numbers so cross-references
> elsewhere (e.g. "Phase 10.4", "Phase 10") stay valid.

---

## Phase 8: Production Hardening Foundations

**Goal**: establish baseline packaging, documentation, and tests. Production readiness is governed by the evidence gates in Phase 12, not by this historical phase heading.

### Milestone 8.1: Testing

- [x] Unit tests across the workspace (coverage is not a gated percentage)
- [x] Integration tests for CLI commands
- [x] Integration tests for web API endpoints
- [x] Example workflow files with validation tests

### Milestone 8.2: Documentation

- [x] Rustdoc on the public APIs (documentation coverage is broad, not a completeness guarantee)
- [x] Example workflow files
- [x] ROADMAP with multi-expert evaluation

### Milestone 8.3: Distribution

- [x] Cargo workspace with workspace dependencies
- [x] CI/CD pipeline (GitHub Actions)
- [x] Per-crate licensing (see Phase 1.1)

---

## Phase 9: Multi-Expert Evaluation Response (v0.3.1)

**Goal**: Address the 300-item expert evaluation report (Issue #29) to improve
framework extensibility, code quality, and documentation.

### Milestone 9.1: Core Framework Enhancements (Completed)

- [x] `GpuSpec` with model, memory, compute capability fields (Expert 1.8, 21.3)
- [x] `ResourceHint` for memory estimation from `input_size` + `memory_scale`; `runtime`/`io_bound` are parsed but not consumed (`lint` W037) (Expert 2.1)
- [x] `format_hint` on Rule parsed and schema-documented — parsed-but-inert: the engine performs no format-specific I/O and `lint` W038 flags every use (Expert 2.3, 5.1)
- [x] `pipe` flag on Rule selects FIFO streaming for exact remote inputs (Expert 1.3)
- [x] `checksum` on Rule for output integrity verification (Expert 1.7, 15.6)
- [x] `rule_metadata` for arbitrary domain metadata (stored and carried through transforms; no report/provenance consumer yet) (Expert 2.9)
- [x] `cache_key` for content-based caching (Expert 15.2)
- [x] `modules` field on EnvironmentSpec for HPC module systems (Expert 13.4)
- [x] `ReferenceDatabase` config section for reference DB versioning (Expert 4.3)
- [x] Data-provenance tracking on `CheckpointState` (workflow content/resolved hashes, include resolutions, output manifests); the standalone `ExecutionProvenance` type was retired (Expert 8.10)
- [x] Checkpoint persistence with save/load to filesystem (Expert 1.1, 12.3)
- [x] `JobStatus` includes Cancelled/TimedOut; `Queued` is represented by the web `RunStatus`, not the core engine enum (Expert 8.5)
- [x] File checksum computation enabling integrity/non-determinism checks (Expert 1.6)
- [x] `Checkpoint` and `Integrity` error variants with context (Expert 6.6)

### Milestone 9.2: Wildcard Enhancements (Completed)

- [x] `WildcardConstraints` for regex pattern validation (Expert 1.4)
- [x] `pattern_to_regex` for file discovery with named captures (Expert 1.4)
- [x] `discover_wildcards_from_pattern` directory scanner (Expert 1.4)

### Milestone 9.3: CLI Enhancements

- [x] `oxo-flow debug` subcommand for inspecting expanded commands (Expert 17.5)
- [ ] Project root/ancestor detection for `.oxoflow` discovery (Expert 16.8) — not implemented; discovery is current-directory only (`main.oxoflow` first, else the first `*.oxoflow`)

### Milestone 9.4: Code Quality (Completed)

- [x] Enhanced rustdoc on lib.rs, error.rs, and public API types (Expert 6.10)
- [x] New error variants with richer context (Expert 6.6)
- [x] Additional re-exports from lib.rs for convenience (Expert 6)
- [x] RuleBuilder complete with all field setters (Expert 6.8)

### Milestone 9.5: Documentation (Completed)

- [x] Updated LIMITATIONS.md with the known limitations at the time; the file must be refreshed as features land (Expert 24.7)
- [x] Updated ROADMAP.md with expert evaluation response phases
- [x] Troubleshooting guide in docs (Expert 29.7)

### Milestone 9.6: Future Work / Follow-ups

- [x] Named inputs/outputs for rules via the map form (`input = { reads = [...] }`, also writable as `input.reads = [...]`)
- [x] `cargo audit` / `cargo deny` wired into `make ci`; the advisory verdict is whatever the current database reports, not a point-in-time "no vulnerabilities" claim
- [x] Performance optimizations: LazyLock for interpreter map, serde_json for event logging
- [x] Webhook support for external notifications (Slack, custom endpoints, HMAC signatures)
- [x] PDF export via wkhtmltopdf — dropped from the issue #83 report redesign, then re-introduced in 0.16 as `-f pdf`/`-f pdf-command` (shells out to wkhtmltopdf)
- [x] Code coverage reporting in Makefile (cargo-tarpaulin target)
- [x] Criterion benchmark regression gate: named-threshold same-host comparison (`make bench-baseline` / `make bench-compare`, policy in `scripts/bench-noise-policy.json`) plus a weekly/dispatch `.github/workflows/bench.yml` job with uploaded result artifacts; baselines are host-specific and not committed, and the gate is deliberately outside per-PR `make ci` (limits and noise policy in `crates/oxo-flow-core/benches/BENCHMARKS.md`)
- [ ] Kubernetes operator / CRD for cloud-native deployment (Expert 14.2)
- [x] CWL v1.2 export (archival, one-directional; no CWL import) (Expert 30.3)
- [ ] CWL import and WDL import/export (Expert 30.3)
- [x] GA4GH WES 1.1.0 server surface (all eight operations; `OXO-FLOW` is the only accepted workflow type and the surface is not claimed as certified) (Expert 30.4)
- [ ] GA4GH TES (Expert 30.4)
- [ ] Interactive CLI wizard for new workflow creation (Expert 16.7)
- [x] Web UI with DAG visualization (Phase 10.4)
- [ ] Property-based testing with proptest (Expert 6.9)
- [ ] Fuzz testing for parser and wildcard engine (Expert 9.6)
- [ ] FHIR/HL7 report output format (Expert 30.6)
- [ ] Multi-tenancy (directory separation plus the dimensional #1129 OS boundary are landed: environment allowlist, Linux CPU/memory/process rlimits, and opt-in Landlock and per-run user + PID namespace modes (#1401); per-run uid/container isolation and default-on sandboxing remain open)
- [x] Job arrays for cluster backends (Expert 13.6) — SLURM/PBS/SGE/LSF array submission plus k8s/AWS/GCP array specs
- [ ] Node feature matching for HPC scheduling (Expert 13.4)
- [ ] Spot/preemptible instance support (Expert 14.10)

## Phase 10: Web UI Implementation Baseline

**Goal**: Transform oxo-flow-web into a multi-tenant, resource-aware scheduling portal.

**Status**: substantial implementation exists. The Phase 12 audit findings that originally blocked
the multi-tenant claim have been addressed only dimensionally: an opt-in OS-level tenant boundary
(environment allowlist always on; Landlock and per-run user + PID namespace modes, fail-closed),
atomic run admission, immutable run snapshots, and lifecycle/lease recovery — each with adversarial
or live evidence (see Stage 12.1). Default-on sandboxing and per-run uid/container isolation remain
open, so the default configuration is not a tenant security boundary. Production scale and
multi-host behavior remain unproven.

### Milestone 10.1: Persistence Layer

- [x] SQLite integration with `sqlx`
- [x] User management schema (Viewer/User/Admin)
- [x] Execution history and job metadata persistence
- [x] Audit log implementation for host-level actions

### Milestone 10.2: Identity & Multi-Tenancy

- [x] Sudo/SSH execution plumbing exists
- [x] User-scoped directory namespaces exist (`workspace/users/<name>/runs/<id>/`)
- [x] Credential storage exists (SSH keys are sealed only when `OXO_FLOW_MASTER_KEY` is configured)
- [x] Permission-aware file browser API

These are implementation primitives, not a tenant security boundary. They do not
establish OS-level account binding for every execution path, resource isolation,
credential scrubbing, or protection from untrusted workflow authors. In the
default configuration the kernel sandbox is off, so cross-tenant path-guessing
reads remain possible.

### Milestone 10.3: Resource Awareness

- [x] Real-time host metrics via `sysinfo`
- [x] HPC cluster polling (SLURM/PBS/SGE/LSF)
- [x] Smart queuing/blocking based on resource availability
- [x] Resource usage dashboards for Admins

### Milestone 10.4: Advanced Lifecycle UI

- [x] Dynamic DAG status coloring (Live SSE)
- [x] Real-time log streaming from backend to UI
- [x] Interactive task control (Pause/Stop/Checkpoint Resume)
- [x] Automated `sample_pattern` discovery from the filesystem (engine-level pattern scan; not a web regex UI)
- [x] Notification system (Webhook: Slack/Discord/custom endpoints, HMAC-SHA256 signatures; email is not implemented)

---

## Phase 11: v0.8 — Domain-Driven Architecture & AI Integration

**Goal**: Refactor to a deterministic core with AI translation layer, collaboration primitives, and three-mode deployment.

### Phase 11.1: Deterministic Core

- [x] Domain-driven module structure (10 domains — `ai`, `auth`, `chat`, `clusters`, `collaboration`, `dag`, `execution`, `ga4gh`, `observability`, `workflow` — plus the `infra` layer)
- [x] `StorageBackend` trait + SQLite backend + PostgreSQL backend (feature-gated)
- [x] Pipeline lifecycle API (parse, validate, prepare, DAG, format, lint, stats, diff, export, search)
- [x] Run lifecycle API (create/list/get, status, DAG status, diagnostics, logs, results, retry, cancel, pause/resume, resume-checkpoint; there is no run PATCH/DELETE route)
- [x] Data discovery API (file analysis, reference genome discovery)
- [x] Diagnostics engine with 31 runtime error patterns
- [x] Three-layer logging (structured events, human-readable, audit)
- [x] RunNode tracking per DAG node
- [x] Smart retry via DAG dependency analysis
- [x] Health check endpoint
- [x] `--mode personal|team|hpc` CLI flag with mode-specific behavior
- [x] ORCID/GitHub OAuth2 authentication module
- [x] License visibility (banner, web footer, API response header)

### Phase 11.2: AI Translation Layer

- [x] `/api/ai/translate` — NL intent → validated .oxoflow pipeline
- [x] `/api/ai/explain` — failure diagnosis with human-readable explanations
- [x] `/api/ai/interpret` — result interpretation with caveats
- [x] `/api/ai/optimize` — parameter optimization
- [x] AI provider architecture with explicit provider selection and credential-based auto-detection; provider behavior is not treated as a silent quality fallback
- [x] AI service zero-write-permission enforcement

### Phase 11.3: Collaboration & Multi-Mode

- [x] Fork, diff, share, import collaboration primitives
- [x] `oxo+{http,https}://` share links and same-deployment import (Web API; there is no cross-instance fetch and no CLI import)
- [x] HPC submission backend (SLURM, PBS, SGE, LSF)
- [x] Three-mode deployment (personal/team/hpc)
- [x] Broad API coverage: 120 OpenAPI-documented operations over 104 paths across 10 domains; coverage is not complete (notably no run update/delete route and no environment-management routes)
- [x] Test suite expanded substantially; the exact pass status must be recorded for the evaluated commit because this historical checklist is not current CI evidence

---

## Phase 12: Research Program Toward Industrial and Publication-Grade Workflow Science

**Status**: staged research program. No Stage 12 exit gate has passed.

**Goal**: establish a defensible, evidence-driven path toward a secure industrial workflow engine and a publication-tier scientific contribution. The target includes *Nature Biotechnology* / *Nature Methods*, but acceptance is not assumed and no manuscript claim is currently supported.

The program must co-design hardware, software, visual design, and user experience. Existing code, prototypes, projections, and simulations are starting points, not completion evidence.

Supporting documents:

- Audit evidence and release blockers: [`docs/superpowers/audits/industrial-scientific-audit-ledger.md`](docs/superpowers/audits/industrial-scientific-audit-ledger.md)
- Research proposal and architectural specification: [`docs/superpowers/specs/industrial-scientific-roadmap.md`](docs/superpowers/specs/industrial-scientific-roadmap.md)
- Implementation and scientific execution protocol: [`docs/superpowers/plans/industrial-scientific-implementation-plan.md`](docs/superpowers/plans/industrial-scientific-implementation-plan.md)

Maturity labels used below:

- **Implemented and verified**: exercised by deterministic tests or measured evidence.
- **Implemented but unproven**: code exists, but production-scale or scientific evidence is absent.
- **Prototype**: usable path with material semantic or operational gaps.
- **Simulation only**: model, fixture, mock, or synthetic result.
- **Planned / blocked**: not implemented or dependent on a release blocker.

### Stage 12.1: Truthful Execution, Persistence & Safe Operations

| Capability | Maturity | Remaining exit evidence |
| :--- | :--- | :--- |
| Unified run-ledger storage abstraction | Implemented and verified | Live PostgreSQL measured (issue #1251): N-way concurrent guarded inserts on one workdir key admit exactly one (`admitted=1`, `errors=0`, one row on disk) at N=16 and N=32, with N distinct keys admitting N (non-vacuity control); a writer killed mid-transaction leaves zero ghost rows and a committed admission stays visible to a fresh connection; two independent `PostgresBackend` instances on one database share the guard without double-claim (`workdir_admitted=1`, `pipeline_claims=1`) and agree on pagination totals. Each measurement was shown able to fail (committing before the kill surfaces a ghost row; dropping `idx_runs_live_workdir` admits >1 winner) (`crates/oxo-flow-web/tests/postgres_concurrency.rs`, harness `scripts/postgres-ledger-campaign.sh`; see [`docs/superpowers/audits/postgres-ledger-2026-11-19.md`](docs/superpowers/audits/postgres-ledger-2026-11-19.md)). Backend-equivalent admission verdicts are additionally asserted by the differential harness `crates/oxo-flow-web/tests/admission_backend_parity.rs` (issue #1312), which runs the SAME claim scenarios through the SAME `claim_run_row` against both backends and compares each verdict vector to one canonical contract (the PostgreSQL arm gates on `OXO_PG_TEST_URL`). **2026-11-26 #1402 campaign** ([`postgres-two-instance-2026-11-26.md`](docs/superpowers/audits/postgres-two-instance-2026-11-26.md); raw output [`data/postgres-1402-campaign-2026-11-26.log`](docs/superpowers/audits/data/postgres-1402-campaign-2026-11-26.log)): two instances on one host and two instances in separate Linux network namespaces share admission and the audit chain (10/20 and 10/10 admitted; byte-identical 40- and 70-event exports); a full outbound partition reports `/api/health` degraded in ~4 s (was 30 s) and a run-list `500 DB_ERROR` in ~5 s; connection exhaustion yields 8/10 structured 500s at ≤5.0 s (was 8/10 client timeouts); a clean restart and a `SIGKILL` crash during an uncommitted transaction both recover (uncommitted rows roll back, WAL recovery logged, same web process, live run completes); per-user quota is isolated across identities. Remaining exit evidence: separate physical hosts, production-scale row counts and sustained load, packet loss/latency/routing partitions, per-query network timeouts (a request already holding a black-holed connection can still block), database media corruption, and cross-host clock skew are NOT measured |
| Kubernetes and cloud batch executors | Prototype (split per backend) | The adapters shell out through `kubectl`, `aws`, `gcloud`, and `tccli`. **Kubernetes** is live-qualified for the tested scope: single-node k3s campaigns (2026-11-24: submit/status/artifacts/logs/SIGINT cancel and image-based environment rendering) and a two-node k3s + NFS campaign (2026-11-26: Indexed array settling per element across both nodes, a dependent rule forced onto the second node by resource fit, outputs returned through the shared volume, `provenance verify` 3/3) — see [`run-on-cluster.md`](docs/guide/src/how-to/run-on-cluster.md) and [`kubernetes-multinode-2026-11-26.md`](docs/superpowers/audits/kubernetes-multinode-2026-11-26.md). A **kind live matrix (2026-12-07)** ([`kubernetes-live-matrix-2026-12-07.md`](docs/superpowers/audits/kubernetes-live-matrix-2026-12-07.md)) closed the measured gaps on a second runtime: dynamic local-path PVC provisioning and a static PV with host-visible outputs, image mode, SIGINT cancel reconciliation, crash-recovery re-attach from a SIGKILLed driver (resume adopted the live Job with no duplicate submission), `resume --abandon-jobs`, and a three-node kind cluster (control-plane + two workers) with an NFS-backed PVC run in image mode and resource-forced cross-node placement; provenance closure was recorded for the baseline (2/2), image-mode (6/6), static-PVC (1/1), and multi-node (3/3) runs. **Tencent Batch** has a 2026-11-26 live campaign ([`tencent-batch-live-2026-11-26.md`](docs/superpowers/audits/tencent-batch-live-2026-11-26.md)): named-env submit `SUCCEED`, state poll, `DescribeTaskLogs` decode, and `TerminateJob` cancel verified; the shared cloud workdir bug was fixed in PR #1421, and arrays require `[cluster.volume]` (fail closed without it). Array/artifact-pull evidence remains outstanding. **AWS Batch** and **GCP Batch** remain blocked at CLI wrappers with mock/wire tests only: the live campaign was not run (no AWS credentials; the GCP endpoint was unreachable from the qualification host), #1390 is closed as not planned for live, and the prerequisites/protocol are in [`cloud-live-campaigns-todo-2026-11-26.md`](docs/superpowers/audits/cloud-live-campaigns-todo-2026-11-26.md). Every cloud backend stays **Prototype** until the per-backend submit/queue/run/cancel/fail/retry/artifact campaign (CL-05/#1158) exists; residual Kubernetes gaps are HA/multi-control-plane and cloud-provider volumes, and the kind matrix nodes are containers on one host (one kernel), so node loss and true multi-host networking are not exercised |
| Range I/O and object-storage staging | Implemented and verified | Measured 2026-11-19 (`docs/superpowers/audits/range-io-staging-2026-11-19.md`): streaming vs eager throughput/peak-RSS, interrupt/resume, bounded backpressure, and scratch footprint over a live S3-compatible store. Residual: WAN object store, GCS/Azure, multi-node, and network-partition campaigns |
| Hardware topology and storage-tier discovery | Prototype | Multi-socket affinity, NUMA locality, NVMe pressure, and fallback performance evidence |
| Team/HPC isolation and RBAC | Implemented but unproven | Dimensional OS boundary landed on the web spawn path (issue #1129): environment allowlist (always on), `RLIMIT_DATA`/`RLIMIT_CPU`/`RLIMIT_NPROC` ceilings (Linux, opt-in knobs), and an opt-in kernel Landlock sandbox (`OXO_FLOW_WEB_SANDBOX=landlock`, Linux 5.13+) that confines the spawned tree to the run workdir + an explicit grant set, denies TCP bind/connect on kernel 6.7+ (ABI v4), and scopes abstract UNIX sockets/signals on 6.10+/6.12+ — fail-closed when the requested sandbox cannot be honored. A second opt-in mode, `OXO_FLOW_WEB_ISOLATION=userns` (Linux), runs the CLI in a per-run user + PID namespace (root inside, server uid outside; a private `/proc`; the run cannot see or signal host/sibling processes, while host-side signals still reach it — that is how cancel works); its dimensions are adversarially tested through the real spawn path (`rb01_userns_adversarial.rs`) and were live-confirmed on a prepared host as uid 1000 ([`userns-isolation-2026-11-27.md`](docs/superpowers/audits/userns-isolation-2026-11-27.md)). The two-tenant adversarial suite (`crates/oxo-flow-web/tests/rb01_sandbox_adversarial.rs`, control run + sandbox run + real-CLI leg) proves every enforced dimension through the real spawn path; RB-01a's environment/rlimit dimensions are CI-verified. The suite was executed on the designated Linux host in the 2026-11-24 qualification (full `make ci` PASS, including `rb01_sandbox_adversarial`; [`linux-qualification-2026-11-24.md`](docs/superpowers/audits/linux-qualification-2026-11-24.md)). A third, prototype composition, `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` (issue #1520 OPT-20, pending security review; live evidence `isolation-composition-2026-12-06.md`), closes the per-run-uid gap the namespaces leave: a per-run dedicated uid from a reserved pool (util-linux setpriv), a per-run cgroup v2 (memory/pids), and workdir/tmpdir confinement, under an explicit root-server privilege contract, adversarially proven through the real spawn path (`rb01_cgroup_uid_adversarial.rs`). Remaining exit evidence: UDP/ICMP and per-tenant containers remain unenforced (residual matrix in the web API reference); all kernel modes are OFF by default and mutually exclusive, so deployments that set none keep the pre-boundary behavior |
| Immutable run history and atomic admission | Implemented and verified | Per-run immutable workdirs (#1130/RB-02: every run owns `users/<u>/runs/<run_id>/`; retry/resume are the only deliberate continuations) and fail-closed create/stage/spawn with compensation (#1131/RB-03: a pre-spawn failure releases the reservation, deletes the run row, and removes the workdir — `tests/pre_spawn_fault_no_spawn.rs`). Admission is one guarded `INSERT ... SELECT ... WHERE NOT EXISTS ... ON CONFLICT DO NOTHING` backed by partial unique indexes on SQLite and PostgreSQL, with live single-host concurrency evidence (`postgres_concurrency.rs`, N=16/32), backend-parity verdicts (`admission_backend_parity.rs`, #1312), and snapshot isolation/concurrency tests (`run_snapshot_isolation.rs`, `run_snapshot_concurrency.rs`). Monotonic compare-and-set lifecycle transitions and restart-safe cancellation are covered by #1256/#1257/#1260 tests (`process_control_integration::cancel_targets_persisted_cluster_after_registry_restart`, compare-and-set tests). Owner leases (`runs.owner_instance`/`heartbeat_at`, a 10 s heartbeat, 90 s TTL, and a 30 s reaper, issue #1402) reconcile a run whose web process died without a terminal write: the measured `kill -9` ghost row is now finalized automatically (`tests/run_lease_reaper.rs`), attributing the wrapper's `.exit-code` when the workdir is reachable (finished orphan → `completed`, still-running orphan → `failed`, quota released). Remaining exit evidence: separate physical hosts, production-scale load, per-query network timeouts, database media corruption, and cross-host clock skew are NOT measured |

### Stage 12.2: Biological Contracts & Human-Centered Visual Design

| Capability | Maturity | Remaining exit evidence |
| :--- | :--- | :--- |
| Backwards-compatible BioTypes declarations and `TYPE-*` diagnostics | Implemented and verified (governed pre-sign-off 83-case expected-reject set) | Governed pre-sign-off campaign #1163/#1396, 2026-11-27: pre-registration amendment 2 fixed `τ_FA = 0.05` and `N_min = 73` before data; the 116 sealed cases (83 expected-reject + 24 authored controls + 9 pre-existing gallery controls) scored 33 TA / 0 FA / 83 TR / 0 FR, codes 116/116, exact 95% upper bound 4.35% ≤ `τ_FA` → POSITIVE (pre-sign-off) ([report](docs/superpowers/audits/biotype-truth-set-governed-2026-11-27.md); [erratum](docs/superpowers/audits/biotype-truthset-governed-erratum-2026-11-28.md)). The result is **static `validate`-surface validation only, single arm** — not execution evidence or biological truth — and it is **not confirmatory**: PR-05 amendment 11 classifies it as a governed pre-sign-off measurement. Remaining exit evidence: independent reanalysis (PR-01 §0 rule 5) and PR-05 C1 reviewer sign-off PENDING (promotion to confirmatory requires an approving C1 disposition); PR-05 must adjudicate the ≥30 control floor (24 held-out authored controls, 9 pre-existing) and the pilot-disjointness interpretation; biological truth and real-pipeline false-positive analysis beyond the sealed corpus; Gate 3 remains unpassed |
| Cohort and metadata contracts (`[workflow.metadata_schema]`, `META-*`) | Implemented and verified | Deterministic harness (N=18 implementer-authored, non-independent fixture workflows through the real `validate --json` surface, 13 of them pinning full `(code,severity,row,column,id)` tuples; CSV/TSV/JSON of one logical table and duplicate-id row shuffles produce one byte-identical typed-canonical digest) and a fixed-seed 10k/100k-row linearity check (100k `evaluate` ≈ 0.59 s and `digest` ≈ 0.59 s in debug) are in-tree (`tests/metadata_contract.rs`, `crates/oxo-flow-core/src/config/metadata/`; [`docs/superpowers/audits/metadata-contracts-2026-11-25.md`](docs/superpowers/audits/metadata-contracts-2026-11-25.md)). Remaining exit evidence: independent (non-implementer) cases and real-world cohort sheets, and per-column validators beyond type/regex/enum. Web-admission parity (issue #1520 OPT-08) is in-tree: `POST /api/runs` evaluates the SAME contract through the same core evaluator on the resolved, override-applied config and refuses `400 RUN_ERROR` before any run row/quota reservation/workdir, pinned fixture-for-fixture against `validate --json` by `crates/oxo-flow-web/tests/opt08_metadata_admission.rs` |
| Header inspection and scientific preflight | Implemented and verified | Evidence landed (issue #1244): all 55 curated `SCI-*` rules are enumerated and adversarially fixture-covered — an adversarial fixture table (`crates/oxo-flow-core/tests/scientific_preflight_adversarial.rs`) asserts positive + corrected-silent + mention-only-silent per rule — and preflight latency is measured (about 13 ms for 200 rules x 1000 samples). The 2026-11 provenance audit pins 51 rules, which carry a checkable authority (no `UNVERIFIED`; five engine-invariant rules cite the oxo-flow spec by path); the four #1471 Waves 1–2 data-inspecting advisories (`SCI-REF-NAMING`, `SCI-BAM-M5`, `SCI-COUNTS-INT`, `SCI-DB-LOAD`) cite their format specifications (FASTA `.fai`, SAM/BAM `@SQ` + `M5`/MD5, VCF `##contig`, Matrix Market, STAR/Kraken2 documentation), and their per-rule provenance audit is pending. `SCI-REPLICATES` was downgraded to documentation-only guidance (small cohorts are often deliberate exploratory designs; no automated finding). See [`docs/superpowers/audits/scientific-preflight-2026-11.md`](docs/superpowers/audits/scientific-preflight-2026-11.md); `SCI-MUTECT2-NO-GERMLINE` is positive-only (see its `NOT_ADVERSARIALLY_EXERCISED` entry) |
| Hybrid re-entry and `[[values]]` expansion | Implemented and verified | Cohort replay measured: N=200 × M=3 → 1609 instances, cold 166.95 s vs resume 0.59 s — the resume arm executes no rules, so the headline metrics are a resume overhead of ≈0.37 ms per completed instance (0.59 s / 1609) and ≈166.36 s of cold execution work avoided; the cold/resume ratio is workload- and N-dependent (78.8× for the same harness at N=50) and the wall-clock numbers are indicative (N=1 per cell, debug binary, synthetic rules), not a constant speedup. Cold == resume identity set and repeated resume stable (fast CI proof `tests/reentry_cohort_replay.rs`, harness `scripts/reentry-cohort-replay.sh`); adversarial crash matrix all **fail-safe** — SIGTERM (exit 143, in-flight rule failed → re-run), SIGKILL (stale `running` cleared → re-run), truncated checkpoint (Execute refuses, preview degrades), unknown-vs-missing required field (harmless vs refuse), and a NEWER `checkpoint_format_version` (Execute refuses — `run`, `--resume-failed`, standalone `resume` before its banner; preview degrades; `status` warns; issue #1309) (`tests/reentry_crash_matrix.rs`; `docs/superpowers/audits/reentry-2026-11.md`). Remaining exit evidence: real power-cut mid-rename and a genuine two-binary cross-version checkpoint matrix are NOT_VALIDATED (audit §5.3) |
| Metropolis design tokens and Metro-DAG renderer | Prototype | Accessibility, semantic safety, mobile, 5,000-10,000-node performance, and visual regression tests |
| Guided editor and cross-surface state | Prototype | Round-trip semantic preservation on unrepresentable constructs is the remaining exit evidence. Proposal diff acceptance (#1147), identity-scoped drafts with fail-closed account confirmation (#1144, `frontend/e2e/identity-scoped-drafts.spec.ts`), and fail-closed validation of stale edits (#1145, `editor-validation-failclosed.spec.ts`) are implemented and covered by real-server e2e tests |

### Stage 12.3: Ecosystem Interoperability & Bounded Remediation

| Capability | Maturity | Remaining exit evidence |
| :--- | :--- | :--- |
| Nextflow/Snakemake import (+ Nextflow DSL2 export, #1319) | Prototype | Representative corpus coverage and round-trip review; **declared-artifact equivalence measured** over all 53 `tests/fixtures/import/**` fixtures (matched 23 / drifted 0 / importer-rejected 30 / not-attempted 0; `docs/superpowers/audits/import-equivalence-2026-11-19.md`, expanded 2026-12-06 by OPT-19 #1520 with nf-core module families and the common Snakemake structures — `docs/superpowers/audits/transpiler-corpus-expansion-2026-12-06.md`, harness `scripts/import-equivalence.sh`) with unsupported-construct reporting verified to name documented out-of-subset constructs. Export round trip (`oxo-flow export-dsl`, `tests/transpile_roundtrip.rs`): 12 accepted fixtures (11 Nextflow + the single Snakemake fixture without unexportable fields) export and re-import byte-identically, 11 accepted Snakemake fixtures are export-refused naming their constructs (`[wildcard_constraints]`/`benchmark`/`log`/`ancient`/`temp_output`/`priority`/`{output}` shell references), 30 importer-rejected fixtures have no model to export. Execution equivalence: a first 3-fixture native triplet (matched 3 / drifted 0 / skipped 0; `docs/superpowers/audits/execution-equivalence-2026-11-21.md`, re-measured 2026-11-29 with the reference engine pins and committed as-run records and instrument/binary hashes under `docs/superpowers/audits/data/execution-equivalence-2026-11-29/`), a first real-world corpus — an nf-core `samtools/faidx` module and a community Snakemake tutorial rule both executed SOURCE vs IMPORTED with byte-identical declared outputs (executed 2 / matched 2 / drifted 0 / skipped 6 with reasons; `docs/superpowers/audits/import-execution-realworld-2026-11-27.md`) — and the OPT-19 expansion on a second host/architecture (macOS arm64): four POSIX-native no-container fixtures plus the docker-backed nf-core faidx pair on the same pinned image digest, all SOURCE vs IMPORTED byte-identical in the 2026-12-06 measurement (executed 5 / matched 5 / drifted 0 / skipped 18 with reasons; a measured `samtools @PG` path-provenance drift was diagnosed and fixed in-fixture, not tuned away; `docs/superpowers/audits/transpiler-corpus-expansion-2026-12-06.md`, harness `scripts/import-execution-equivalence.sh`); four importer defects found by the expanded corpus were filed upstream (#1543–#1546) and are all fixed on 2026-12-07: #1543 (multi-`module` accumulation), #1544 (Snakemake `resources: runtime` seconds), #1545 (names-only `envvars:` named refusal) and #1546 (shell `{{...}}` escape collapse, with escaped literals that spell an engine placeholder refused at import). The 2026-12-06 execution measurement predates the #1546 shell fix; a post-fix report-only re-run on the same host executed 4 and matched 4 (19 skipped with reasons), and its per-arm records are committed under `docs/superpowers/audits/data/import-execution-postfix-2026-12-07/`. Remaining exit evidence: a corpus-wide, multi-tool, multi-host campaign over the conda/modules/container backend matrix (designed in `transpiler-corpus-expansion-2026-12-06.md` §8, ready on the prepared tx-ubuntu qualification host) and a second independent derivation of the truth table |
| Causal fault diagnosis | Prototype | Seeded fault-injection campaign (13 cases: the 10-case baseline plus three held-out repairable classes added by #1278): 7/13 static detection, 10/13 diagnostic attribution, 10/13 repair proposal, 13/13 executability (2026-11-29 re-run; committed per-case evidence in `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`) |
| Repair application and successful rerun | Prototype | Seeded campaign (v0.32.0 verified-repair loop, #1187 fence corrective + #1278 held-out repairable classes; re-run 2026-11-29 on current main with committed per-case raw logs, not the historical GLM run): 6/13 applied, 6/13 verified, 6/13 rerun successfully — 6/6 infrastructure class (the 3 original infra seeds plus 3 distinct classes added by #1278: cpu_limit, ulimit, shared_library); 0/4 admission-abort class (repair-eligible since #1265, but the 2026-11-29 provider/model produced no auto-appliable patch); 3 advisory findings have no runtime fault. Evidence: `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`. Remaining exit evidence: broader coverage beyond the seeded infrastructure classes on real (non-seeded) faults and larger N |
| CLI/Web/VS Code remediation continuity | Prototype | The reviewed patch now applies, verifies, and audits on every surface: the CLI `run --apply-patch` seam (#1308), the web `POST /api/runs/{id}/apply-repair` route + `GET /api/runs/{id}/repair` record reader, and the VS Code `oxo-flow.applyRepair` command shell the same CLI verified-repair path. The cross-surface parity harness (`tests/remediation_continuity.rs`) proves byte-identical applied workflow + identical `REPAIR_*` checkpoint outcome across the three surfaces (the extension leg replays the CLI path under the extension's exact argv — the extension shells the CLI by construction, and its argv shape is pinned by its own unit tests). Remaining exit evidence: adoption on real (non-seeded) repair workflows and the SPA affordance for pasting a reviewed patch |

### Stage 12.4: Empirical Science, Human Factors & Publication

| Study | Maturity | Remaining exit evidence |
| :--- | :--- | :--- |
| AI synthesis and fault-injection benchmark | Operational field evidence (pre-registered development-set executions plus the executed held-out multi-provider v3 campaign; no significant per-provider B-vs-C difference) | A pre-registered 36-intent × 3-arm × 3-seed execution (324 cells, 2026-11-28) measured Arm A `unconstrained` 0/108, Arm B `syntax-only` 92/108 (85.2%), and Arm C `full-contract` 49/108 (45.4%) intention-to-treat; pre-registered exact McNemar with Holm adjustment: raw B vs C exact p=1.6e-11, Holm-adjusted p < 1e-6 (Edwards sensitivity raw p=9.0e-10). All 59 C failures are ONE contiguous provider transport outage (zero tokens, ~7.1 s each, never reached the model), so the ITT B > C is not a contract-feedback effect. The gate-level per-protocol matched subset is null (B 47/48 vs C 48/48, p=1.0), but the session-level subset is C 39/48 vs B 48/48 (exact p=0.0039): in the matched set, 8 C gate successes exhausted the correction-round budget after advisory D003/D004 reference/binary warnings were fed back as hard failures, and 1 ended in a transport error (the full 108-cell arm has 9 max-round exhaustions). C costs roughly 1.9× input / 2.1× output tokens and 1.8× wall time on the matched cells. The intents are **not held out**; an independent post-hoc audit found 15 specified SOUND + 3 vague SOUND, 10 AMBIGUOUS, 6 GATE-UNFAIR, 1 FLAWED (`wgbs-bismark`, including a gate-passing bwa-mem → bismark_extractor counterexample), and 1 DUPLICATE (`chipseq-broad`). Evidence: [`ai-synthesis-ablation-governed-2026-11-28.md`](docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md) plus the sanitized 324-cell manifest (with per-cell session outcomes), four-population statistics, mechanism evidence, and intent audit. The corrected v2 intent set (`eval/frontier/intents-v2.json`, same 36 ids/tiers/domains) and the vague-exclusion reporting contract are frozen for the v2 development-set campaign, and the harness used a deterministic `--order interleaved`. The v2 pre-registered execution (324 cells, 2026-11-29/30; binary `9b5d5217…`, harness `de71c53b…`, intents `11d4686e…`) measured A 0/99, B 72/99, C 71/99 on the 33 specified intents at layer (c); exact McNemar B vs C b=7/c=8, p=1.0 (Holm p=1.0), per-protocol p=0.549, post-hoc outage-excluded (28 intents) p=1.0. The L3c fix removed the v1 max-round regression; C is neutral, not superior, at ~14% higher cost. Evidence: [`ai-synthesis-ablation-v2-20261129-194255.md`](docs/superpowers/audits/ai-synthesis-ablation-v2-20261129-194255.md) plus the sanitized manifest and stats. The held-out multi-model campaign was executed 2026-12-01/12-02 (648 cells; binary `519da734…`, harness `abd7b27a…`, intents `5c7d882a…`): Arm A 0/198, Arm B 89/198, Arm C 74/198 at layer (d); no per-provider B vs C contrast was significant after Holm (exact p=0.1460 / 0.4545 / 0.3018), the direction is consistently C ≤ B, pooled secondary p=0.0315 (b=14/c=29) and all-cells sensitivity p=0.0153 (labeled sensitivity, never the primary); the Qwen stratum was degraded by 23 HTTP 429 cells and a tail rate-limit cascade. Evidence: [`ai-synthesis-ablation-v3-20261201-010115.md`](docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md). The post-hoc mechanism diagnosis records the true terminal causes (engine-arm failures were overwhelmingly infrastructure: 101 Arm B / 114 Arm C cells; zero extraction failures), so the ITT numbers are not capability estimates; the stable-provider systematic plan is `eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`. The v3 cumulative layer decomposition is documented for users in `docs/guide/src/reference/ai-eval.md` ("Cumulative judge layers"): layer (b) equals layer (a) for every arm, the method guard (c) blocked exactly 1 B cell and 0 C cells, and the method-steps layer (d) is a keyword text proxy (a comment or an `echo` naming a tool satisfies it); (b)/(c) are kept as near-zero-cost guards because two campaigns are not enough evidence to delete them, and the historical v1 `wgbs-bismark` gate-passing counterexample (fixed in v2 via `forbids: ["bwa"]`, absent from the v3 fixture) must not be cited as a current one. A curated provider-free contract-control corpus (`eval/frontier/contract_controls/` with `test_contract_controls.py`) pins the deterministic outcome the product guarantees — parse, `validate` (blocking TYPE-001), plan admission (E005) — and asserts known-good/known-bad separation against committed engine-recorded verdicts. An execution-verified secondary outcome is PRE-REGISTERED and unexecuted (`eval/frontier/EXECUTION_LAYER_PREREGISTRATION.md`): a ≤36-cell tiny-input, digest-pinned-container subset with a bounded cost (≤6 images ≤1 GB each, ≤9 h wall, never per-PR CI) to be executed with the stable-provider campaign; it does not rewrite any frozen v1/v2/v3 evidence. Remaining: an outcome that credits scientific method correctness, the blinded rubric appendix (executed; control validity failed, so no arm comparison is reported), and a stable-provider or randomized-arm design; no-progress-round bounding and Signac/Seurat knowledge remain open; no publication decision is claimed. This is not a PR-06 campaign and is out of scope for PR-05 (PR-05 §2.4); it must not be folded into #1164 or labeled pre-sign-off data. |
| Cross-architecture reproduction | Governed pre-sign-off campaign measured (native x86_64 vs native aarch64) | PR-06 §C4 amendment 6 froze `τ_ARCH = 0.80`/`n_min = 3` before data collection: two deterministic workflows, 24 declared artifacts in eight classes of three, one pinned multi-arch manifest-list digest, native `linux/amd64` (`tx-ubuntu`) vs native `linux/arm64` (Apple Silicon Docker Desktop VM, no qemu), excluded `uname -m` negative control. Result: **24/24 SHA-256 identical** (100%, exact 95% CI [85.75%, 100%]), eight/eight classes stable, category POSITIVE (pre-sign-off); the negative control differed. A post-hoc effective-unit sensitivity (epic #1445 L2a; no change to the frozen decision) records the 24 artifacts as 2 workflows / 8 classes: the all-identical exact 95% lower bound is 0.158 at workflow level and 0.631 at class level, both below `τ_ARCH = 0.80`, so the POSITIVE depends on the pre-registered artifact-level unit and the interval is a fixed-corpus description, not population precision. Evidence: [`cross-arch-provenance-governed-2026-11-27.md`](docs/superpowers/audits/cross-arch-provenance-governed-2026-11-27.md). The result is **not confirmatory**: PR-05 amendment 11 classifies it as a governed pre-sign-off measurement. Remaining exit evidence: PR-05 C4 independent sign-off (PENDING; promotion to confirmatory requires an approving C4 disposition), independent replication, a broader corpus from a NEW pre-registered campaign (not a post-hoc addition to the frozen 2-workflow corpus), more workflows/tool versions, a third architecture (RISC-V), other environment backends, and the environment-lock matrix with differing tool versions |
| Cohort and hardware scalability | Operational field evidence only; no controlled benchmark | The cluster path is exercised by live production Slurm deployments. Crash-restart (#1083), cluster observability (#1085), dispatch-order (#1089), and CPU-oversubscription (#1080) findings were addressed with regression tests on `main`. Still required: a completed production campaign, measured throughput/cost data, and pre-registered scalability campaigns on named hardware |
| Human-factors study | Simulation only | Ethics approval, real participants, randomized task order, and complete SUS/TLX analysis |
| Manuscript and artifact package | Planned / blocked | No journal submission, acceptance, independent replication, or journal-ready package exists; a bioRxiv preprint is cited in the README |

---

## Technology Stack

| Component | Technology |
|-----------|-----------|
| Language | Rust (2024 edition) |
| Async runtime | tokio |
| CLI framework | clap (derive) |
| Serialization | serde + toml |
| HTTP client | reqwest |
| Web framework | axum |
| Logging | tracing |
| Error handling | thiserror (library) + anyhow (binary) |
| Testing | cargo test + integration tests |
| CI/CD | GitHub Actions |
| Documentation | MkDocs + rustdoc |
| License | Per crate: Apache-2.0 except `oxo-flow-web` (Academic/Commercial) |
