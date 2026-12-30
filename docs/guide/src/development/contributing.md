# Contributing

Thank you for considering contributing to oxo-flow! This guide covers everything you need to get started. For a one-screen summary, see the root [`CONTRIBUTING.md`](https://github.com/Traitome/oxo-flow/blob/main/CONTRIBUTING.md); this page is the detailed reference.

---

## Development Setup

### Prerequisites

- **Rust 1.98** (edition 2024, `rust-version = "1.98.0"`, pinned by `rust-toolchain.toml`) — [rustup.rs](https://rustup.rs)
- **Git 2.x+**
- **Node.js + npm** (CI pins Node 22; `npx` is used by `docs-lint`) — required by `frontend-lint` and `extension-test`
- **Python 3** (CI uses 3.12) — standard library only for `scripts/translate_docs.py`, `docs-i18n-check`, and `claims-check`
- **`cargo audit` and `cargo deny`** — `cargo install cargo-audit cargo-deny`
- **`gitleaks`** — required by the `secrets` gate ([releases](https://github.com/gitleaks/gitleaks/releases))
- **MkDocs Material toolchain** (optional, for docs builds) — `pip install -r docs/guide/requirements.txt` installs the pinned `mkdocs-material`, `mike`, and `jieba` (the Chinese search segmenter required by `hooks/search_guard.py` for the Chinese build)

### Clone and Build

```bash
git clone https://github.com/Traitome/oxo-flow.git
cd oxo-flow
cargo build --workspace
```

### Run Tests

```bash
make test
```

`make test` runs `PATH="$(pwd)/target/debug:$PATH" cargo test --workspace -- --test-threads=1`.
The `PATH` prefix makes every bare `oxo-flow` lookup resolve to the fresh debug
build instead of a stale `cargo install` copy, and single-threaded execution keeps
local runs deterministic (CI runs the same suite with default parallelism and a
single failed-test re-run — see the flaky-test policy below). To run the suite
by hand, use the same command:
`PATH="$PWD/target/debug:$PATH" cargo test --workspace -- --test-threads=1`.

Focused tests:

```bash
cargo test -p oxo-flow-core <module_or_test_name>              # unit + integration tests in one crate
cargo test --test web_role_matrix                              # deployment + 3-role simulation matrix (auth, RBAC, persistence, base-path)
cargo test --test web_integration                              # web API integration tests
cargo test --test preview_parity <test_name> -- --nocapture    # one integration test with output shown
```

Build the binaries first (`cargo build --workspace`) when a test spawns
`oxo-flow` or `oxo-flow-web`; `tests/common/mod.rs` locates them next to the
test binary in `target/debug`.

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
# Runs 27 gates, in Makefile order:
#   fmt, clippy, unwrap-tripwire, build, test, schema-drift, skill-drift,
#   version-check, audit, deny, aws-legacy-tripwire, issue-id-tripwire,
#   npmmirror-tripwire, truthset-stamp, claims-check, docs-diagrams-check,
#   secrets, docs, docs-lint, docs-i18n-check, frontend-lint, eval-tests,
#   eval-lint, provenance-check, reports-regen, bench-docs-check, extension-test
```

The `ci:` target in the `Makefile` is the single source of truth for this list;
`tests/agents_md_coverage.rs` parses it and fails when `AGENTS.md` or either
contributing guide omits a gate or its checklist row. `make ci` and CI are
deliberately not identical: `npmmirror-tripwire`, `truthset-stamp`,
`provenance-check`, and `reports-regen` run only locally (no workflow invokes
them), while CI adds feature-combination `cargo check`s, the PostgreSQL storage
smoke test, and the failed-test single re-run. On pull requests and branch
pushes, CI path-filters jobs through the `changes` job (its `filters:` block in
`.github/workflows/ci.yml` is the source of truth): `frontend-assets` and the
Playwright `frontend` e2e run on `frontend/**` or `crates/oxo-flow-web/**`,
`extension` on `editors/vscode/**`, `docs/schema/**`, `scripts/bump-version.sh`,
or the CLI/core crates (`crates/oxo-flow-cli/**`, `crates/oxo-flow-core/**`),
`desktop` on `crates/oxo-flow-desktop/**`, `crates/oxo-flow-web/**`,
`scripts/desktop-smoke.sh`, or `Makefile`, `docker-build` on the Dockerfiles,
`crates/**`, `frontend/**`, `src/**`, `Cargo.toml`, or `Cargo.lock`, the
`build-linux`/`build-macos` release builds on `crates/**`, `src/**`,
`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `Cross.toml`, or
`.cargo/**`, and `eval-tests`/`eval-lint` on `eval/**` or
`crates/oxo-flow-ai/src/knowledge/**`. Tag pushes, manual dispatches, and a
failed filter job bypass these filters. Invocations also differ: `make test`
runs `--test-threads=1` where CI uses the default parallelism (both prepend
`target/debug` to `PATH`), and `frontend-lint` uses `npm install` where CI
uses `npm ci`.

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
├── editors/vscode/      # First-party VS Code extension
├── examples/            # Example workflows (.oxoflow files)
├── tests/               # Integration tests
└── docs/                # Documentation (MkDocs; English `src/`, Chinese `src-zh/`, `i18n/`)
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
git checkout -b feat/short-slug-2026-12-30
```

Use `<type>/<short-slug>[-YYYY-MM-DD]` (the date suffix is optional), e.g.
`fix/wildcard-nested-2026-12-30`. Never commit directly to `main`; changes land
through pull requests. Use `git worktree add` when you need parallel checkouts.

### 2. Make your changes

- Keep changes focused — one feature or fix per PR
- Add tests for new functionality
- Update documentation if behavior changes (including the Chinese twin + `docs/guide/i18n/state.json`)
- Regenerate any generated artifact your change affects (see [Regenerating generated artifacts](#regenerating-generated-artifacts))

### 3. Run CI checks

```bash
make ci
```

All required checks must pass (same order as the `Makefile` `ci:` target):

- [x] `fmt` — `cargo fmt -- --check` (formatting)
- [x] `clippy` — `cargo clippy --workspace --all-targets -- -D warnings` (all warnings are errors)
- [x] `unwrap-tripwire` — production `--lib --bins` targets carry no bare `.unwrap()`; use reason-bearing `.expect("...")`
- [x] `build` — `cargo build --workspace`
- [x] `test` — `make test` (full workspace suite, `target/debug` on `PATH`, `--test-threads=1`)
- [x] `schema-drift` — workflow JSON schema: CLI copy matches the docs canonical copy (`docs/schema/oxoflow-v1.schema.json`)
- [x] `skill-drift` — embedded SKILL.md matches the docs canonical copy
- [x] `version-check` — every version location agrees with Cargo.toml
- [x] `audit` — `cargo audit`
- [x] `deny` — `cargo deny --workspace check` plus the separate desktop lockfile check (both run by `make deny`)
- [x] `aws-legacy-tripwire` — legacy AWS TLS stack stays out of the s3-storage graph
- [x] `issue-id-tripwire` — no internal issue IDs in user-facing pages
- [x] `npmmirror-tripwire` — package-lock resolved URLs use the canonical npm registry
- [x] `truthset-stamp` — BioType truth-set evidence is reproducible from its stamped commit
- [x] `claims-check` — quantitative and maturity claims (including the governed BioType, cross-architecture, AI-ablation, and import primary results) match their machine-readable sources; registry in `docs/claims.json`
- [x] `docs-diagrams-check` — every pipeline Mermaid diagram in the gallery and tutorial pages matches the DAG the built CLI prints (`oxo-flow graph -f mermaid`, or `--expanded` where the page documents the expanded runtime DAG)
- [x] `secrets` — gitleaks scan
- [x] `docs` — rustdoc build with warnings denied
- [x] `docs-lint` — MD032 (blank line before a list) + MD056 (table column count) over `docs/guide/src/**/*.md`, `docs/guide/src-zh/**/*.md`, and the root `README.md`/`ROADMAP.md`/`AGENTS.md`/`CONTRIBUTING.md`; pinned markdownlint-cli2, rules config `docs/md032-md056.jsonc`
- [x] `docs-i18n-check` — translation unit tests plus the offline source/target freshness gate (`docs/guide/src-zh/` and `docs/guide/i18n/state.json` stay in sync with `docs/guide/src/`)
- [x] `frontend-lint` — eslint + `tsc -b` SPA typecheck
- [x] `eval-tests` — deterministic judge/statistics contracts, governed-decision recomputation from committed results, import-summary consistency, evidence path hygiene
- [x] `eval-lint` — gold-set consistency
- [x] `provenance-check` — publication artifacts carry provenance
- [x] `reports-regen` — checked-in reports regenerate from their harnesses
- [x] `bench-docs-check` — `BENCHMARKS.md` inventory matches the `[[bench]]` targets and their `criterion_group!` registrations
- [x] `extension-test` — VS Code extension fast gate (`npm ci`, compile, unit tests, `vsce package`)

### 4. Commit with Conventional Commits

Commit subjects and PR titles follow [Conventional Commits](https://www.conventionalcommits.org/) `<type>(<scope>): <summary>`. The `cliff.toml` git-cliff configuration groups entries in `CHANGELOG.md` by type: `feat`, `fix`, `perf`, `refactor`, `docs`, `style`, `ci`, `chore`, `test`, and `build`. PRs are squash-merged, so the **PR title becomes the commit subject and the changelog entry**; do not edit `CHANGELOG.md` by hand (CI regenerates it with git-cliff at release time, and `chore: bump version` / `docs: update CHANGELOG` commits are filtered out of it). Mark a breaking change with `!` after the type or scope (for example `feat(cli)!: drop legacy --flag`) and describe the migration in the PR body.

```
feat(cli): add SLURM job array support
fix(core): correct wildcard expansion for nested patterns
perf(scheduler): avoid re-hashing unchanged inputs
docs(reference): update CLI reference for new subcommands
test(web): add integration tests for web API
refactor(core): simplify DAG cycle detection
style(web): format SPA components
ci: pin the gitleaks release checksum
build: bump MSRV to 1.98
chore(deps): update dependencies
```

### 5. Submit a Pull Request

- Target the `main` branch from a topic branch named `<type>/<short-slug>[-YYYY-MM-DD]` (never commit directly to `main`)
- Fill in [`.github/PULL_REQUEST_TEMPLATE.md`](https://github.com/Traitome/oxo-flow/blob/main/.github/PULL_REQUEST_TEMPLATE.md); the PR title must be a Conventional Commit because it becomes the changelog entry on squash merge
- Include a clear description of what changed, why, and how you tested it
- Reference issues with `Fixes #N` (closes the issue when the PR merges) or `Refs #N` (links without closing) in the PR body
- Keep generated artifacts in the same PR — see [Regenerating generated artifacts](#regenerating-generated-artifacts)
- Ensure `make ci` passes and there are no unresolved review comments
- Review expectations come from [GOVERNANCE.md](https://github.com/Traitome/oxo-flow/blob/main/GOVERNANCE.md): routine PRs need one approving review from a maintainer or designated reviewer; significant changes (public API, architecture, project direction) need an issue or discussion, at least two maintainer approvals, a 5-business-day comment period, and no unresolved objections from maintainers; major changes (new execution backend, breaking API change, new file format) follow the RFC process via an `rfc`-labelled issue
- Report security vulnerabilities privately per [SECURITY.md](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md) — never in a public issue or PR

---

## Regenerating Generated Artifacts

Several files are produced by tooling and checked by `make ci`. Regenerate them in the same PR as the source change that requires them:

| Artifact | Regenerate with | Gate / CI check |
|---|---|---|
| Chinese page + `docs/guide/i18n/state.json` | `python3 -I scripts/translate_docs.py translate --workers 2` for changed pages, or `python3 -I scripts/translate_docs.py record-direct <source-relative paths>` after hand-writing a translation | `docs-i18n-check`, CI `docs-strict` |
| SPA assets in `crates/oxo-flow-web/static/` | `cd frontend && npm run build`, then commit the changed files under `crates/oxo-flow-web/static/` | CI `frontend-assets` job diffs the committed tree against a fresh build |
| VS Code completion data in `editors/vscode/src/generated/` (`oxoflow-completions.json`, `graph-formats.ts`) | `cd editors/vscode && npm run generate` (drift check only: `npm run generate:check`) | CI `extension` job runs `generate:check` |
| Embedded agent docs `crates/oxo-flow-cli/assets/SKILL.md` | `make sync-skill` (copies `docs/guide/src/SKILL.md`, which is canonical) | `skill-drift` |
| CLI schema copy `crates/oxo-flow-cli/schema/oxoflow-v1.schema.json` | `cp docs/schema/oxoflow-v1.schema.json crates/oxo-flow-cli/schema/oxoflow-v1.schema.json` (`docs/schema/oxoflow-v1.schema.json` is canonical) | `schema-drift` |
| `docs/claims.json` | Edit the registry when a claimed number legitimately changes; `make claims-check` re-derives every claim from the built binary, sources, and generated OpenAPI spec | `claims-check` |
| `CHANGELOG.md` | Do not edit by hand — git-cliff regenerates it from Conventional Commit subjects at release time (`cliff.toml`) | CI `sync-version` / `release` |
| Contributor list in `README.md` | `make contributors` prints the current human contributors from git history; edit `README.md` by hand | manual |

---

## Adding a New CLI Subcommand

1. Add the Clap subcommand variant in `crates/oxo-flow-cli/src/main.rs`
2. Implement the handler function
3. Add integration tests
4. Update CLI documentation in `docs/guide/src/commands/` and regenerate the Chinese twin pages
5. Run `make claims-check` (it asserts the subcommand count in `README.md`, `AGENTS.md`, `docs/guide/src/vision.md`, `docs/guide/src/reference/architecture.md`, and `docs/index.html`); `tests/docs_cli_drift.rs` (run under `make test`) asserts the count in `CONTRIBUTING.md`, `docs/guide/src/index.md`, and `docs/superpowers/plans/linux-server-validation-protocol.md` too. If the count changes, update every listed surface.
6. If the command is agent-facing, update `docs/guide/src/SKILL.md` and run `make sync-skill`
7. If the workflow format changed, edit `docs/schema/oxoflow-v1.schema.json` (canonical), copy it to `crates/oxo-flow-cli/schema/`, and run `cd editors/vscode && npm run generate`

---

## Adding a New Core Feature

1. Add or modify the relevant module in `crates/oxo-flow-core/src/`
2. Update `lib.rs` to export new public types
3. Add unit tests in the same file
4. Update API documentation
5. If the workflow format, CLI behavior, or a claimed number changes, follow the regeneration steps in [Regenerating generated artifacts](#regenerating-generated-artifacts) and update `docs/claims.json`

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
make test
```

`make test` is the same suite as `cargo test --workspace` with `target/debug` prepended to `PATH` and `--test-threads=1` (see [Run Tests](#run-tests)).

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
- Translation maintenance: [`docs/guide/i18n/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/guide/i18n/README.md) (Chinese-only file with an English summary at the top); `make docs-i18n-check` runs the unit tests and offline freshness gate. Regenerate changed pages with `python3 -I scripts/translate_docs.py translate --workers 2`, or record a hand-written translation with `python3 -I scripts/translate_docs.py record-direct <source-relative paths>`
- Short contributor entry point: [`CONTRIBUTING.md`](https://github.com/Traitome/oxo-flow/blob/main/CONTRIBUTING.md); review and decision rules: [`GOVERNANCE.md`](https://github.com/Traitome/oxo-flow/blob/main/GOVERNANCE.md); vulnerability reporting: [`SECURITY.md`](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md)
- API docs: `cargo doc --workspace --open`
- When CLI behavior changes, update the corresponding command reference page

The docs build is a hard gate (issue #1520 OPT-16): `mkdocs.yml` sets
`strict: true`, so broken relative links, dead anchors, and bad nav entries
abort the build everywhere — locally, the PR CI `docs-strict` job
(`mkdocs build --strict` with the same pinned `docs/guide/requirements.txt`
toolchain the `deploy-pages` mike job installs), and the main-branch deploy
itself. Markdown structure is gated separately by `make docs-lint`
(MD032 + MD056 over `docs/guide/src/**/*.md`, `docs/guide/src-zh/**/*.md`, and
the root `README.md`/`ROADMAP.md`/`AGENTS.md`/`CONTRIBUTING.md`): a merged `||`
table row silently drops the extra cells in every renderer, which is how a whole
ROADMAP maturity row once stopped rendering.

Chinese documentation is a complete, separately built edition rather than a
language plugin inside the English build. The initial edition was authored
directly by coding agents; later updates can use the OpenAI-compatible
provider configured in `docs/guide/i18n/config.json` with at most two workers.
The PR `docs-strict` job builds
both configurations; `make ci` runs the translation unit tests plus the
offline source/target hash and protected-content gate. English remains the
canonical source. A documentation PR that changes English pages must include
the regenerated Chinese pages and `docs/guide/i18n/state.json` from
`python3 -I scripts/translate_docs.py translate --workers 2` — or, when the
Chinese page is written by hand, from
`python3 -I scripts/translate_docs.py record-direct <source-relative paths>`,
which re-validates protected fragments and records the new target hash —
reviewed with the same change. Pages listed in `docs/guide/i18n/config.json`
`exclude` (currently `development/changelog.md`) have no translated twin. Pushes
to `main` touching English sources also trigger the `docs-translate.yml`
workflow, which opens a refresh PR on branch `codex/chinese-docs-auto`.
Release-version rebases are deterministic and do not invoke a model. The deploy job uses mike `--deploy-prefix zh`, preserving English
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

Open issues through the [template chooser](https://github.com/Traitome/oxo-flow/issues/new/choose) — blank issues are disabled. The templates prefill the title prefix and label:

- `[BUG]` — bug reports: include `oxo-flow --version`, your OS, install method, a minimal workflow, and the output of `oxo-flow validate <workflow>` / `oxo-flow lint <workflow>` (or the diagnostic code, e.g. `E005`, `W029`, `META-001`)
- `[FEATURE]` — feature requests: the problem, proposed solution, and alternatives considered
- `[Real-World Testing]` — deployment reports from real clusters, environments, and datasets (success or failure)
- `[RFC]` — major changes (new execution backend, breaking API change, new file format) that follow the RFC process in [GOVERNANCE.md](https://github.com/Traitome/oxo-flow/blob/main/GOVERNANCE.md)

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

**Never file a security vulnerability as a public issue** — follow
[SECURITY.md](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md).

Your feedback directly shapes our roadmap. Thank you for helping make oxo-flow better!

---

## Questions?

Open an issue through the [template chooser](https://github.com/Traitome/oxo-flow/issues/new/choose) for bug reports, feature requests, real-world deployment reports, and RFCs. For usage questions, check the [documentation](https://traitome.github.io/oxo-flow/latest/) or [Ask DeepWiki](https://deepwiki.com/Traitome/oxo-flow) first; security reports follow [SECURITY.md](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md) and never go in a public issue.
