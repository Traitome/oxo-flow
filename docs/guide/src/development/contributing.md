# Contributing

Thank you for considering contributing to oxo-flow! This guide covers everything you need to get started.

---

## Development Setup

### Prerequisites

- **Rust 1.98+** (edition 2024, `rust-version = "1.98.0"`) — [rustup.rs](https://rustup.rs)
- **Git 2.x+**
- **MkDocs 1.5+** (optional, for docs) — `pip install mkdocs-material`

### Clone and Build

```bash
git clone https://github.com/Traitome/oxo-flow.git
cd oxo-flow
cargo build --workspace --verbose
```

### Run Tests

```bash
cargo test --workspace --verbose
```

Focused suites (needs `cargo build --workspace` first when the test
spawns the web server):

```bash
cargo test --test web_role_matrix   # deployment + 3-role simulation matrix (auth, RBAC, persistence, base-path)
cargo test --test web_integration   # web API integration tests
```

#### Flaky-test policy

CI runs the full suite once; if it fails, ONLY the failed tests are
re-run a single time — passing then classifies the failure as a
load-timing flake (the job stays green with a warning annotation),
failing again is a genuine regression (the job goes red). The cap is
exactly one re-run: persistent breakage is never masked.

When writing time-sensitive tests, do not assert on wall-clock margins
that only hold on an idle machine — grant the generous window in the
test itself (e.g. an explicit long grace for signal handling) so the
assertion measures the property under test, not machine load. A first
run that flakes under CI load is a test bug, not an engine bug; fix
the window before adding retries.

### Run All CI Checks Locally

```bash
make ci
# Runs: cargo fmt --check, cargo clippy --workspace --all-targets -D warnings,
#       unwrap-tripwire (`-D clippy::unwrap_used` over production `--lib --bins`),
#       cargo build, cargo test, schema-drift, skill-drift, version-check,
#       cargo audit, cargo-deny, aws-legacy-tripwire (fails if the legacy AWS
#       TLS stack re-enters the s3-storage graph), issue-id-tripwire (fails if
#       internal issue IDs leak into user-facing pages), npmmirror-tripwire,
#       truthset-stamp, secrets scan, docs build, docs-lint,
#       frontend-lint (eslint + `tsc -b` SPA typecheck),
#       eval-tests, eval-lint, provenance-check, reports-regen, claims-check,
#       docs-diagrams-check, bench-docs-check, extension-test
```

---

## Project Structure

```
oxo-flow/
├── crates/
│   ├── oxo-flow-core/   # Core library: DAG, executor, environments, reporting
│   ├── oxo-flow-ai/     # AI companion — provider abstraction, skill system, agent framework
│   ├── oxo-flow-cli/    # CLI binary (oxo-flow command)
│   ├── oxo-flow-web/    # Web REST API (axum-based)
│   └── oxo-flow-desktop/# Desktop shell (outside the cargo workspace; see licensing)
├── frontend/            # Web UI (embedded SPA)
├── examples/            # Example workflows (.oxoflow files)
├── tests/               # Integration tests
└── docs/                # Documentation (MkDocs)
```

---

## Code Style

| Convention | Rule |
|---|---|
| **Formatting** | `cargo fmt` — enforced in CI |
| **Linting** | `cargo clippy --workspace --all-targets -- -D warnings` — all warnings are errors |
| **Panics** | Production code compiles without `cfg(test)` and carries no bare `.unwrap()` — use a reason-bearing `.expect("...")`; the `unwrap-tripwire` gate enforces this |
| **Error handling** | `thiserror` for library errors, `anyhow` for binary errors |
| **Naming** | `snake_case` for functions, `PascalCase` for types |
| **Async** | `tokio` for async runtime |
| **Logging** | `tracing` for structured logging |

---

## Making Changes

### 1. Create a branch

```bash
git checkout -b feat/my-feature
```

### 2. Make your changes

- Keep changes focused — one feature or fix per PR
- Add tests for new functionality
- Update documentation if behavior changes

### 3. Run CI checks

```bash
make ci
```

All required checks must pass:

- [x] `cargo fmt -- --check`
- [x] `cargo clippy --workspace --all-targets -- -D warnings`
- [x] `unwrap-tripwire` (production `--lib --bins` targets carry no bare `.unwrap()`; use reason-bearing `.expect("...")`)
- [x] `cargo build --workspace`
- [x] `cargo test --workspace`
- [x] `schema-drift` (workflow JSON schema: CLI copy matches the docs canonical copy)
- [x] `skill-drift` (embedded SKILL.md matches the docs canonical copy)
- [x] `version-check` (every version location agrees with Cargo.toml)
- [x] `cargo audit`
- [x] `cargo deny --workspace check` plus the separate desktop lockfile check (both run by `make deny`)
- [x] `aws-legacy-tripwire` (legacy AWS TLS stack stays out of the s3-storage graph)
- [x] `issue-id-tripwire` (no internal issue IDs in user-facing pages)
- [x] `npmmirror-tripwire` (package-lock resolved URLs use the canonical npm registry)
- [x] `truthset-stamp` (BioType truth-set evidence is reproducible from its stamped commit)
- [x] `secrets` scan
- [x] `docs` build (rustdoc with warnings denied)
- [x] `docs-lint` (MD032 blank-line-before-list + MD056 table-column-count gate over `docs/guide/src/**/*.md` and the root `README.md`/`ROADMAP.md`/`AGENTS.md`; pinned markdownlint-cli2, rules config `docs/md032-md056.jsonc`)
- [x] `frontend-lint` (eslint + `tsc -b` SPA typecheck)
- [x] `eval-tests` (deterministic judge/statistics contracts, governed-decision recomputation from committed results, import-summary consistency, evidence path hygiene)
- [x] `eval-lint`
- [x] `provenance-check` (publication artifacts carry provenance)
- [x] `reports-regen` (checked-in reports regenerate from their harnesses)
- [x] `claims-check` (quantitative and maturity claims — including the governed BioType, cross-architecture, AI-ablation, and import primary results — match their machine-readable sources, registry in `docs/claims.json`)
- [x] `docs-diagrams-check` (every pipeline Mermaid diagram in the gallery and tutorial pages matches the DAG the built CLI prints — `oxo-flow graph -f mermaid`, or `--expanded` where the page documents the expanded runtime DAG)
- [x] `extension-test` (VS Code extension fast gate)

### 4. Commit with Conventional Commits

We use [Conventional Commits](https://www.conventionalcommits.org/) for automated changelog generation:

```
feat: add SLURM job array support
fix: correct wildcard expansion for nested patterns
docs: update CLI reference for new subcommands
test: add integration tests for web API
refactor: simplify DAG cycle detection
chore: update dependencies
```

### 5. Submit a Pull Request

- Target the `main` branch
- Include a clear description of what changed and why
- Reference related issues if applicable
- Ensure CI passes

---

## Adding a New CLI Subcommand

1. Add the Clap subcommand variant in `crates/oxo-flow-cli/src/main.rs`
2. Implement the handler function
3. Add integration tests
4. Update CLI documentation in `docs/guide/src/commands/`

---

## Adding a New Core Feature

1. Add or modify the relevant module in `crates/oxo-flow-core/src/`
2. Update `lib.rs` to export new public types
3. Add unit tests in the same file
4. Update API documentation

---

## Testing Guidelines

| Test type | Location |
|---|---|
| Unit tests | `#[cfg(test)]` modules within source files |
| Integration tests | `tests/` directory at workspace root |
| Web API tests | `crates/oxo-flow-web/tests/` (plus unit tests in `src/`) |
| CLI tests | `crates/oxo-flow-cli/tests/` (plus unit tests in `src/`) |
| Preview parity contract | `tests/preview_parity.rs` |

Run all tests:

```bash
cargo test --workspace --verbose
```

### Parity contract tests (`tests/preview_parity.rs`)

`run` and `dry-run` must agree on **what would execute**, not just on
profile merging. `tests/preview_parity.rs` enforces this as an executable
assertion matrix: for each scenario it predicts with `dry-run --json`
(parsing `checkpoint_preview.plan`), then executes a real `run` on the
identical state, and asserts the predicted will-run set equals the set of
rules that actually executed (captured via an execution log each rule's
shell appends to — file-system ground truth, independent of checkpoint
bookkeeping).

The matrix covers every invalidation source: fresh runs without a
checkpoint, same-size input rewrites (content-hash path), large-file
size changes (metadata path), config key changes, profile fill
differences, `when` condition flips (both directions), deleted outputs,
legacy checkpoints without manifest hashes, `--target` subsets, and
`--samples` subsets with queue-level cascades.

If you change `run`'s invalidation or skip semantics (or the preview's),
add or extend a scenario here. If the change diverges from the preview,
CI fails immediately with the predicted-vs-executed sets in the message —
no human has to notice the drift.

A useful self-check while developing in this area is mutation testing:
temporarily break one side (e.g., drop the `when`-false skip from the
preview classification, or ignore config-change invalidation in `run`)
and confirm the matching scenario turns red before reverting.

---

## Documentation

- MkDocs source: `docs/guide/src/`
- Simplified Chinese source: `docs/guide/src-zh/` (synchronized from the English source; do not hand-copy the tree)
- Build locally: `cd docs/guide && mkdocs serve`
- Build Chinese locally: `cd docs/guide && mkdocs serve --config-file mkdocs.zh.yml`
- Translation maintenance: [`docs/guide/i18n/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/guide/i18n/README.md); `make docs-i18n-check` runs the unit tests and offline freshness gate
- API docs: `cargo doc --workspace --open`
- When CLI behavior changes, update the corresponding command reference page

The docs build is a hard gate (issue #1520 OPT-16): `mkdocs.yml` sets
`strict: true`, so broken relative links, dead anchors, and bad nav entries
abort the build everywhere — locally, the PR CI `docs-strict` job
(`mkdocs build --strict` with the same pinned `docs/guide/requirements.txt`
toolchain the `deploy-pages` mike job installs), and the main-branch deploy
itself. Markdown structure is gated separately by `make docs-lint`
(MD032 + MD056 over the guide tree and the root `README.md`/`ROADMAP.md`/
`AGENTS.md`): a merged `||` table row silently drops the extra cells in
every renderer, which is how a whole ROADMAP maturity row once stopped
rendering.

Chinese documentation is a complete, separately built edition rather than a
language plugin inside the English build. The initial edition was authored
directly by coding agents; later updates can use the OpenAI-compatible
provider configured in `docs/guide/i18n/config.json` with at most two workers.
The PR `docs-strict` job builds
both configurations; `make ci` runs the translation unit tests plus the
offline source/target hash and protected-content gate. English remains the
canonical source. A documentation PR that changes English pages must include
the regenerated Chinese pages and `docs/guide/i18n/state.json` from
`python3 -I scripts/translate_docs.py translate --workers 2`, reviewed with
the same change. Release-version rebases are deterministic and do not invoke
a model. The deploy job uses mike `--deploy-prefix zh`, preserving English
URLs and publishing the same versions under `/zh/<version>/`.

The header version/stars widget is rendered **at build time** from
`extra.source` (see `overrides/partials/source.html` and the `Inject docs
source facts` step in the `deploy-pages` CI job), not fetched from
`api.github.com` in each visitor's browser. The CI job exports
`OXO_FLOW_DOCS_SOURCE_VERSION` (the mike version being deployed: `dev` or the
release tag) and `OXO_FLOW_DOCS_SOURCE_STARS` (from an authenticated `gh api`
call); `mkdocs.yml` reads them via `!ENV`. Locally both default to empty and
the widget simply shows the icon + repository name.

Chinese site search is segmented at build time by `jieba` (pinned in
`docs/guide/requirements.txt`); `hooks/search_guard.py` fails the Chinese
build when `jieba` is missing or the generated search index is not
segmented, instead of letting Material degrade silently. The same hook
demotes the changelog page in search on both sites (`page.meta.search.boost
= 0.5`, applied before Material indexes the page) and fails either build when
the written `search_index.json` no longer carries that boost, because the
auto-generated changelog's repeated section titles otherwise outrank tutorial
and contributing pages. The configuration, measured effect, and thresholds
are documented in
[`docs/guide/i18n/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/guide/i18n/README.md).

---

## Licensing

| Crate | License |
|---|---|
| oxo-flow-core | Apache 2.0 |
| oxo-flow-ai | Apache 2.0 |
| oxo-flow-cli | Apache 2.0 |
| oxo-flow-desktop | Apache 2.0 |
| oxo-flow-web | Dual (Academic free / Commercial paid) |

By contributing, you agree that your contributions will be licensed under the same terms as the project.

---

## We Need Your Real-World Feedback

oxo-flow is designed for real-world bioinformatics workflows, but we need your help to make it dependable across diverse deployment scenarios.

### Why Your Feedback Matters

Our CI pipeline validates basic functionality, but it cannot replicate the complexity of real-world deployments:

- **Cluster configurations** vary widely (SLURM partitions, PBS queues, SGE complexes, LSF queues)
- **Environment setups** differ (conda channels, module systems, Singularity versions)
- **Bioinformatics tools** have version-specific quirks
- **GPU scheduling** behavior varies by cluster
- **Data scales** from single samples to population cohorts
- **Workflow patterns** include complex dependencies, conditional execution, scatter-gather

### How to Contribute Feedback

**Success Stories**: Share your workflow that worked perfectly — helps us document proven patterns.

**Problem Reports**: Even "small" issues matter — environment detection failures, unclear error messages, unexpected scheduling behavior.

**Feature Requests**: Missing something? Tell us what would make oxo-flow better for your use case.

### Opening an Issue

When reporting real-world testing results, please use the `[Real-World Testing]` prefix in your issue title:

```
[Real-World Testing] SLURM GPU job scheduling fails on cluster with multiple partitions
[Real-World Testing] Conda environment detection issue with custom channels
[Real-World Testing] Success: Completed 500-sample WGS pipeline on PBS cluster
```

Include details about:

- Your cluster type and version (e.g., "SLURM 22.05.3")
- The workflow or command you ran
- What happened vs. what you expected
- Any error messages or logs (sanitized if needed)

Your feedback directly shapes our roadmap. Thank you for helping make oxo-flow better!

---

## Questions?

Open an issue at [github.com/Traitome/oxo-flow/issues](https://github.com/Traitome/oxo-flow/issues) for questions, bug reports, or feature requests.
