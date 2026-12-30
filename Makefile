.PHONY: ci fmt clippy unwrap-tripwire build test coverage bench bench-baseline bench-compare bench-docs-check bench-docs-write bench-tools-test bench-macro bench-comparative bench-execution bench-execution-check bench-poll bench-poll-check audit deny aws-legacy-tripwire issue-id-tripwire npmmirror-tripwire truthset-stamp claims-check docs-diagrams-check secrets docs docs-lint docs-i18n-check frontend-lint frontend-test schema-drift skill-drift sync-skill version-check eval-tests eval-lint eval-verify provenance-check reports-regen extension-test extension-integration desktop-smoke contributors frontend-build frontend-dev dev bundle-static bundle-desktop bundle-macos bundle-deb bundle-rpm bundle-appimage help

## Run all local CI quality-gate checks (27 gates; this `ci:` target is the
## single source of truth for the list — tests/agents_md_coverage.rs parses it
## and fails if AGENTS.md or either contributing guide omits a gate).
## Most gates mirror steps in the "Test" job of ci.yml, but the two are not
## identical. Local-only gates that no workflow runs: npmmirror-tripwire,
## truthset-stamp, provenance-check, reports-regen. CI-only steps that `make
## ci` does not run: feature-combination `cargo check`s, the PostgreSQL storage
## smoke test, and the failed-test single re-run. On pull requests and branch
## pushes several CI jobs are path-filtered through the `changes` job (its
## `filters:` block in ci.yml is the source of truth): frontend-assets and the
## Playwright frontend e2e (frontend/**, crates/oxo-flow-web/**), extension
## (editors/vscode/**, docs/schema/**, scripts/bump-version.sh,
## crates/oxo-flow-cli/**, crates/oxo-flow-core/**), desktop
## (crates/oxo-flow-desktop/**, crates/oxo-flow-web/**,
## scripts/desktop-smoke.sh, Makefile), docker-build (Dockerfile,
## Dockerfile.release, crates/**, frontend/**, src/**, Cargo.toml, Cargo.lock),
## the Linux/macOS release builds (crates/**, src/**, Cargo.toml, Cargo.lock,
## rust-toolchain.toml, Cross.toml, .cargo/**), and eval-tests/eval-lint
## (eval/**, crates/oxo-flow-ai/src/knowledge/**). Tag pushes,
## workflow_dispatch, and a failed filter job bypass these filters; the Test
## job checks out full history only when the eval steps run (otherwise the
## checkout stays shallow so the gitleaks tree scan is fast). Invocations also
## differ: `make test` runs --test-threads=1 where CI runs the default
## parallelism (both prepend target/debug to PATH), and `frontend-lint` uses
## `npm install` where CI uses `npm ci`.
ci: fmt clippy unwrap-tripwire build test schema-drift skill-drift version-check audit deny aws-legacy-tripwire issue-id-tripwire npmmirror-tripwire truthset-stamp claims-check docs-diagrams-check secrets docs docs-lint docs-i18n-check frontend-lint eval-tests eval-lint provenance-check reports-regen bench-docs-check extension-test

fmt:
	cargo fmt -- --check

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

## Production-unwrap tripwire (issue #1490 P3): `--lib --bins` compiles the
## production targets WITHOUT `cfg(test)`, so a bare `.unwrap()` there is an
## unreasoned panic on a production path. Every such site from the 2026-12
## review now carries a reason-bearing `.expect("...")`; a genuinely
## justified new unwrap uses `#[expect(clippy::unwrap_used, reason = "...")]`
## as the escape hatch. Covers the default-feature graph (feature-gated
## storage backends are compiled by CI's feature-combination checks, which
## this lint does not inspect).
unwrap-tripwire:
	cargo clippy --workspace --lib --bins -- -D clippy::unwrap_used

build:
	cargo build --workspace

test:
	PATH="$$(pwd)/target/debug:$$PATH" cargo test --workspace -- --test-threads=1

audit:
	cargo audit --no-fetch 2>&1 || cargo audit

## Dependency-policy gate: license allowlist, duplicate/wildcard bans and
## crate-source checks (config in deny.toml, #557).
deny:
	cargo deny --workspace check
	cargo deny --manifest-path crates/oxo-flow-desktop/Cargo.toml --config deny.toml check

## AWS legacy-client tripwire (#658, inverted by #876): the legacy
## hyper-0.14 / rustls-0.21 / h2-0.3 stack was removed from the
## s3-storage graph by declaring aws-sdk-s3 with default-features = false
## minus `rustls` (#876), and all AWS-stack advisory ignores were deleted
## from .cargo/audit.toml and deny.toml. The gate now FAILS when the
## legacy stack re-appears in the graph (regression = re-linked), and
## fails if engine code references the legacy connector. Cargo.lock must
## be up to date for the graph probe to be meaningful.
aws-legacy-tripwire:
	@if cargo tree -p oxo-flow-core --features s3-storage -i h2@0.3.27 >/dev/null 2>&1; then \
	  echo "aws-legacy-tripwire: legacy h2 0.3 is BACK in the s3-storage graph — the #876 fix regressed; remove it (issue #658/#876)"; \
	  exit 1; \
	else \
	  echo "aws-legacy-tripwire: h2 0.3 absent from the s3-storage graph — legacy stack stays out (issue #876)"; \
	fi
	@if grep -rn "hyper_014" crates --include="*.rs"; then \
	  echo "aws-legacy-tripwire: the legacy connector is referenced in engine code — re-assess the #876 feature-level fix"; \
	  exit 1; \
	fi

## Issue-ID tripwire: user-facing marketing surfaces (docs/index.html,
## README.md, editors/vscode/README.md) must not leak internal tracker IDs —
## readers have no issue-tracker access. Detection uses issue-shaped
## patterns (`Issues? #[0-9]+`, `#N / #M`), never hex-color exclusion, which
## is blind to 3-digit IDs (#204) byte-identical to CSS hex colors. The
## docs/guide/src "(issue #NNN)" reference-doc citations are deliberately
## out of scope.
issue-id-tripwire:
	@if grep -nE 'Issues? #[0-9]+|#[0-9]+ */ *#[0-9]+' docs/index.html README.md editors/vscode/README.md; then \
	  echo "issue-id-tripwire: internal issue IDs leaked into user-facing pages — replace with descriptive text"; \
	  exit 1; \
	else \
	  echo "issue-id-tripwire: user-facing pages clean of internal issue IDs"; \
	fi

## Lockfile registry tripwire: package-lock.json resolved URLs must point at
## registry.npmjs.org. Lockfiles are generated on dev machines whose npm
## registry may point at a mirror (e.g. registry.npmmirror.com); `npm ci`
## uses the lockfile's resolved URLs verbatim (replace-registry-host only
## rewrites npmjs URLs at fetch time, never foreign ones), so a mirror
## outage then takes down CI's npm installs — this happened twice
## (v0.30.0 tag run + main run 42745452182, 2026-11-10).
npmmirror-tripwire:
	@if grep -n 'registry\.npmmirror\.com' editors/vscode/package-lock.json frontend/package-lock.json; then \
	  echo "npmmirror-tripwire: mirror URLs leaked into a package-lock.json — re-canonicalize the resolved URLs against registry.npmjs.org (npm install with --registry does NOT rewrite untouched entries)"; \
	  exit 1; \
	else \
	  echo "npmmirror-tripwire: lockfile resolved URLs all point at registry.npmjs.org"; \
	fi

## Truth-set stamp drift gate (#1348): the `commit` stamped in
## docs/superpowers/audits/data/biotype-truth-set-results.json is the commit
## whose tree produced the measured results — it must be an ancestor of HEAD
## and contain every case (and [[include]] fixture) the results list, so the
## artifact stays reproducible as stamped. The stamp is harness-written:
## re-run scripts/biotype-truth-set.sh at HEAD and commit its output when
## this gate fails.
truthset-stamp:
	@bash scripts/check-truthset-stamp.sh

## Documentation-claims drift gate: the quantitative and maturity claims in
## README.md, ROADMAP.md, AGENTS.md, and docs/guide/src/** must match their
## machine-readable sources. docs/claims.json names the source for each claim
## (built CLI help/JSON, core constants, evidence JSON, the generated OpenAPI
## spec through examples/openapi_counts.rs, or a directory listing) and the
## assertions the docs must satisfy; scripts/check-doc-claims.py is
## stdlib-only, no-network, and runs after `build` because it executes the
## built binary. A stale count or a retired maturity sentence fails the gate
## instead of surviving until the next audit.
claims-check: build
	@cargo build --quiet -p oxo-flow-web --example openapi_counts
	@python3 -I scripts/check-doc-claims.py

## Documentation-diagram drift gate: every pipeline Mermaid diagram in the
## gallery and tutorial pages (the "Pipeline Overview" boxes) must match the
## DAG the built CLI prints (`oxo-flow graph -f mermaid`, or `--expanded`
## where the page documents the expanded runtime DAG). The diagrams are
## hand-maintained copies of the workflow DAG and have silently dropped
## edges and producers before; scripts/check_doc_diagrams.py derives the
## expected topology from the engine, so a workflow change that alters the
## DAG fails here until the diagram and its prose are updated. Runs after
## `build`; negative-control unit tests run first.
docs-diagrams-check: build
	@python3 -I -m unittest discover -s scripts/tests -p 'test_doc_diagrams.py'
	@python3 -I scripts/check_doc_diagrams.py

## Secret-scanning gate over the git history and working tree (config in
secrets:
	gitleaks detect

## Build rustdoc for the workspace with warnings denied (#557). Doc builds
## were never gated, so broken intra-doc links and name collisions rotted
## silently; -D warnings makes this a real gate.
docs:
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

## #551/#1385: MD032 (blank line before a list) is the repo's documented
## markdown invariant (AGENTS.md "Markdown lists"). It used to be gated only
## in the main-branch docs deploy, so a PR could merge a list error and turn
## main red (`reference/ai-eval.md` did exactly that). The rules config is a
## committed plain `*.jsonc` file: markdownlint-cli2 parses a plain jsonc as
## a rules config, whereas a `*.markdownlint-cli2.jsonc` is parsed as an
## OPTIONS object (needs a "config" wrapper), and process-substitution paths
## are rejected (no recognized extension). Pinned so an upstream release
## cannot flip the gate with no change in this repository.
##
## #1520 OPT-16: MD056 (table column count) joined the gate because a merged
## `||` table row in ROADMAP.md silently dropped a whole maturity row ("Cohort
## and hardware scalability" — an extra cell's data is discarded by every GFM
## renderer without any error). Scope widened from the guide tree to the four
## root docs an agent or a claims gate reads first (README.md, ROADMAP.md,
## AGENTS.md, CONTRIBUTING.md); docs/superpowers/** stays OUT of scope on
## purpose — it is a 300+-file historical audit archive and linting it
## wholesale is a separate, larger cleanup.
docs-lint:
	npx --yes markdownlint-cli2@0.24.0 --config docs/md032-md056.jsonc "docs/guide/src/**/*.md" "docs/guide/src-zh/**/*.md" "README.md" "ROADMAP.md" "AGENTS.md" "CONTRIBUTING.md"

## Chinese translation unit tests and the offline coverage/hash/protected-token
## freshness gate. Provider credentials are never needed by either command.
docs-i18n-check:
	python3 -I -m unittest discover -s scripts/tests -p 'test_translate_docs.py'
	python3 -I -m unittest discover -s scripts/tests -p 'test_check_docs_zh_site.py'
	python3 -I scripts/translate_docs.py check
	python3 -I scripts/translate_docs.py nav --check

## Lint and type-check the frontend SPA: eslint plus the same `tsc -b`
## typecheck the CI "Frontend (lint + build assets)" job runs inside
## `npm run build`. CI-only extras: the lockfile-exact `npm ci` install,
## the hard production-dependency audit (`npm audit --omit=dev`), and the
## vite bundle build. Local installs use `npm install --no-audit` because
## the audit endpoint is external (registry.npmjs.org).
frontend-lint:
	cd frontend && npm install --no-audit --no-fund && npm run lint && npm run typecheck

## Eval-harness unit tests: deterministic judge logic plus evidence-stage,
## paired-statistics, hardware-ingestion, and cohort-measurement contracts.
## Also gates the primary research results against committed evidence: the
## sealed #1163 decision is recomputed from the per-case results (fail closed
## on drift), the import-equivalence summary must be internally consistent,
## and docs/superpowers/audits/data/** must carry no absolute host paths
## (/Users/, /home/). Silent rot here would turn missing evidence into
## fabricated conclusions.
eval-tests:
	python3 -m unittest discover -s eval/scripts
	python3 -m unittest discover -s eval/frontier -p 'test_*.py'
	python3 -m unittest discover -s eval/benchmarks -p 'test_*.py'

## Eval gold consistency over eval/gold/*.csv (issue #172): fabricated
## negative names colliding with the knowledge base, gold-vs-KB version
## drift after a knowledge refresh, missing provenance evidence, and
## declared DAG edges absent from the reference's engine graph. Needs a
## built engine binary for the DAG check (cargo build --workspace).
eval-lint:
	python3 eval/scripts/check_gold.py --no-fetch-community

## Cryptographic evidence audit for the eval gold set (issue #172): verifies
## 100% hash integrity in eval/review/evidence.jsonl and expert reviewer sign-off.
eval-verify:
	python3 eval/scripts/verify_gold.py

## Publication-artifact provenance gate (#1305): validates the provenance
## manifest is well-formed and FAILS CLOSED when a publication-facing report
## under docs/superpowers/plans/ carries a measured number with no provenance
## entry. Regenerate the manifest with `--emit` after pinning a new build.
provenance-check:
	python3 eval/benchmarks/provenance_manifest.py --check

## Regeneration gate for the publication-facing reports' generator outputs
## (#1305): re-runs the four generators (provider-free) and byte-diffs the
## markdown outputs / selective-key diffs the JSON outputs against the
## committed snapshots in eval/benchmarks/snapshots/, failing closed on drift.
## Host-dependent fields (hardware host inventory, cohort wall-time latency)
## are excluded BY NAME in eval/benchmarks/reports_regen.py — never silently —
## and an unexpected new generator field fails the gate. The hand-authored
## report bodies themselves are NOT generator output (ledger wave-5 honesty
## finding); their attribution is gated by provenance-check above. Refresh a
## snapshot after a deliberate generator change with --emit, review, commit.
reports-regen:
	python3 eval/benchmarks/reports_regen.py --check

## Run frontend Playwright e2e tests (needs the Rust server; see ci.yml).
frontend-test:
	cd frontend && npx playwright test

## VS Code extension (editors/vscode) fast gate: compile, unit tests, and a
## real `vsce package` so manifest/packaging problems fail before CI does.
## The extension has zero runtime dependencies; this needs network only for
## the first `npm ci`.
extension-test:
	cd editors/vscode && npm ci --no-audit --no-fund && npm run compile && npm run unit-test && npm run package

## VS Code extension integration tests: headless VS Code driving the locally
## built CLI (cargo build -p oxo-flow-cli). Linux needs xvfb on PATH.
extension-integration:
	cargo build -p oxo-flow-cli
	cd editors/vscode && OXOFLOW_TEST_BIN="$(CURDIR)/target/debug/oxo-flow" npm run integration-test

## Desktop shell lifecycle smoke (ledger UX-09, #1151): launch the excluded
## wry/tao shell against an isolated HOME, prove the embedded server came up and
## a second instance is refused, then require a clean SIGTERM exit. Needs a
## logged-in display; on headless Linux xvfb + WebKitGTK are required. Not in
## `make ci` — GUI toolchains stay out of the workspace gate (AGENTS.md); the
## CI `desktop` job runs this same script.
desktop-smoke:
	cd crates/oxo-flow-desktop && cargo build
	bash scripts/desktop-smoke.sh

## Single-source rule: the CLI-embedded workflow schema must match the
## docs copy (the docs copy is canonical; `oxo-flow schema` serves the
## CLI copy — drift means users validate against an outdated schema).
schema-drift:
	diff -q crates/oxo-flow-cli/schema/oxoflow-v1.schema.json docs/schema/oxoflow-v1.schema.json >/dev/null 2>&1 || { echo "schema drift: sync crates/oxo-flow-cli/schema with docs/schema"; exit 1; }

## Single-source rule: the SKILL.md embedded in the CLI (`oxo-flow agent-docs`
## writes it into projects) must match the docs copy (canonical, served at
## /latest/SKILL/). The copy lives inside the crate because cargo
## package/publish only ships crate-local files. `make sync-skill` refreshes it.
skill-drift:
	diff -q crates/oxo-flow-cli/assets/SKILL.md docs/guide/src/SKILL.md >/dev/null 2>&1 || { echo "skill drift: run 'make sync-skill' (docs/guide/src/SKILL.md is canonical)"; exit 1; }

sync-skill:
	@cp docs/guide/src/SKILL.md crates/oxo-flow-cli/assets/SKILL.md
	@echo "synced crates/oxo-flow-cli/assets/SKILL.md from docs/guide/src/SKILL.md"

## Single-source rule: every place the project version appears — Cargo.toml
## ([package], [workspace.package], dep pins), both lockfiles, CITATION.cff,
## the Dockerfile ARG default, the excluded desktop crate, the frontend
## manifests, README and the docs — must agree with [workspace.package].
## scripts/bump-version.sh is the one implementation; the release job runs the
## same script with --set, so local and CI cannot diverge.
version-check:
	@bash scripts/bump-version.sh --check

## Generate code coverage report (requires cargo-tarpaulin).
coverage:
	cargo tarpaulin --workspace --out Xml --out Html --output-dir target/coverage

## Run criterion micro-benchmarks in every crate that owns a benches/ tree.
## The crate list comes from scripts/bench_inventory.py, so a new bench crate
## is measured without editing this file. Criterion keeps its default `base`
## baseline under target/criterion and may print a change summary, but the
## enforced regression gate is bench-baseline -> bench-compare.
bench:
	@set -e; \
	packages=$$(python3 -I scripts/bench_inventory.py --list-crates) || { \
		echo "bench: cannot enumerate bench crates" >&2; exit 1; \
	}; \
	if [ -z "$$packages" ]; then echo "bench: no bench crates found" >&2; exit 1; fi; \
	for package in $$packages; do \
		echo "cargo bench --locked -p $$package"; \
		cargo bench --locked -p "$$package"; \
	done

## Record the local criterion baseline (label `baseline`) used by
## bench-compare. Results live under target/criterion (gitignored): criterion
## results are host-specific, so the scheduled CI gate records a same-host
## baseline instead of committing one.
bench-baseline:
	python3 -I scripts/bench_env.py --output target/criterion/bench-env-baseline.json
	@set -e; \
	packages=$$(python3 -I scripts/bench_inventory.py --list-crates) || { \
		echo "bench-baseline: cannot enumerate bench crates" >&2; exit 1; \
	}; \
	if [ -z "$$packages" ]; then echo "bench-baseline: no bench crates found" >&2; exit 1; fi; \
	for package in $$packages; do \
		echo "cargo bench --locked -p $$package -- --save-baseline baseline"; \
		cargo bench --locked -p "$$package" -- --save-baseline baseline; \
	done

## Re-measure (label `candidate`) and apply the same threshold/noise policy as
## .github/workflows/bench.yml (scripts/bench-noise-policy.json). Fails on a
## mean regression above the policy threshold; refuses to gate when the
## recorded baseline came from a different host/toolchain.
bench-compare:
	python3 -I scripts/bench_env.py --output target/criterion/bench-env-candidate.json
	@set -e; \
	packages=$$(python3 -I scripts/bench_inventory.py --list-crates) || { \
		echo "bench-compare: cannot enumerate bench crates" >&2; exit 1; \
	}; \
	if [ -z "$$packages" ]; then echo "bench-compare: no bench crates found" >&2; exit 1; fi; \
	for package in $$packages; do \
		echo "cargo bench --locked -p $$package -- --save-baseline candidate"; \
		cargo bench --locked -p "$$package" -- --save-baseline candidate; \
	done
	python3 -I scripts/bench_regression.py \
		--baseline-root target/criterion --baseline-label baseline \
		--candidate-root target/criterion --candidate-label candidate \
		--baseline-env target/criterion/bench-env-baseline.json \
		--candidate-env target/criterion/bench-env-candidate.json \
		--policy scripts/bench-noise-policy.json --require-env

## Fail when crates/oxo-flow-core/benches/BENCHMARKS.md's generated inventory
## drifts from the bench crates' targets/sources (every crate that owns a
## benches/ tree). The generator's unit tests run first (drift, unregistered
## bench file, threshold and environment-mismatch negative controls) so a
## broken checker cannot pass.
bench-docs-check: bench-tools-test
	python3 -I scripts/bench_inventory.py --check

bench-tools-test:
	python3 -I -m unittest discover -s scripts/tests -p 'test_bench_*.py'

## Regenerate the BENCHMARKS.md inventory block after adding/removing benches.
bench-docs-write:
	python3 -I scripts/bench_inventory.py --write

## Run macro-benchmarks (CLI-driven lifecycle, scaling, reliability).
bench-macro:
	python3 benches/macro/suite.py --oxo-flow target/debug/oxo-flow --output benches/macro/results

## HTTP poll-path load harness (issue #1520 OPT-06): starts the release web
## server against a real 1000-rule noisy run and measures p50/p95 + server
## CPU for /status, /dag-status, /ai-status under 20 concurrent pollers.
## Not part of per-PR CI. Committed evidence uses dated names under
## benches/poll/results/ (results/README.md APPEND convention).
BENCH_POLL_RESULTS ?= benches/poll/results/poll-latest.json
BENCH_POLL_BASELINE ?=
bench-poll:
	cargo build --release -p oxo-flow-cli -p oxo-flow-web
	python3 benches/poll/suite.py run \
		--web target/release/oxo-flow-web \
		--oxo-flow target/release/oxo-flow \
		--output $(BENCH_POLL_RESULTS)

## Evaluate benches/poll/thresholds.json (structural guards + pinned p95/CPU
## bounds; the before/after ratio needs BENCH_POLL_BASELINE). Exit 1 on a
## failed assertion, 2 malformed.
bench-poll-check:
	python3 benches/poll/suite.py check \
		--results $(BENCH_POLL_RESULTS) \
		$(if $(BENCH_POLL_BASELINE),--baseline $(BENCH_POLL_BASELINE),)

## Cross-engine comparative benchmark against Nextflow/Snakemake (requires
## tools). Renamed from `bench-compare` so that name can carry the criterion
## regression comparison above.
## Build the release CLI first: cargo build --release -p oxo-flow-cli
## Pinned to the versions recorded in benches/comparative/results (2026-11-28);
## a present engine with a different version fails the target. Engines absent
## from PATH are skipped by the harness (the identity records the skip).
BENCH_NXF_VER ?= 26.10.6
BENCH_SMK_VER ?= 9.27.2
bench-comparative:
	@if command -v nextflow >/dev/null 2>&1; then \
	  nextflow -version 2>&1 | grep -q 'version $(BENCH_NXF_VER)' || { \
	    echo "bench-comparative: Nextflow $(BENCH_NXF_VER) required; found $$(nextflow -version 2>&1 | awk '/version/ {print $$2; exit}')"; \
	    exit 1; \
	  }; \
	fi
	@if command -v snakemake >/dev/null 2>&1; then \
	  test "$$(snakemake --version)" = "$(BENCH_SMK_VER)" || { \
	    echo "bench-comparative: Snakemake $(BENCH_SMK_VER) required; found $$(snakemake --version)"; \
	    exit 1; \
	  }; \
	fi
	NXF_VER=$(BENCH_NXF_VER) NXF_OFFLINE=true \
	  ./benches/comparative/run_comparison.sh 10 target/release/oxo-flow
	NXF_VER=$(BENCH_NXF_VER) NXF_OFFLINE=true \
	  ./benches/comparative/run_comparison.sh 100 target/release/oxo-flow

## Real-execution scaling benchmark over a frozen matrix (issue #1520
## OPT-01): drives the RELEASE binary and records wall/user/sys, peak RSS,
## checkpoint size, .oxo-flow footprint, the N-large/N-small per-rule ratio,
## and an all-skipped negative control. Not part of per-PR CI — the
## weekly/dispatch gate is .github/workflows/bench-execution.yml with the
## same-host baseline policy as bench.yml. Matrix and honest limits:
## benches/execution/README.md. The default output is a gitignored scratch
## name; committed evidence uses dated file names (results/README.md).
BENCH_EXECUTION_RESULTS ?= benches/execution/results/execution-latest.json
BENCH_EXECUTION_BASELINE ?=
bench-execution:
	cargo build --release -p oxo-flow-cli
	python3 benches/execution/suite.py run \
		--oxo-flow target/release/oxo-flow \
		--output $(BENCH_EXECUTION_RESULTS)

## Evaluate benches/execution/thresholds.json against a result document
## (structural guards always; regression entries need a same-host baseline
## via BENCH_EXECUTION_BASELINE). Exit 1 on a failed assertion, 2 malformed.
bench-execution-check:
	python3 benches/execution/suite.py check \
		--results $(BENCH_EXECUTION_RESULTS) \
		$(if $(BENCH_EXECUTION_BASELINE),--baseline $(BENCH_EXECUTION_BASELINE),)

## Build the frontend SPA from source.
frontend-build:
	cd frontend && npm install && npm run build

## Start the frontend dev server (port 5173) with API proxy to localhost:3000.
frontend-dev:
	cd frontend && npm run dev

## Start both the API server and frontend dev server (Ctrl-C stops both).
dev: frontend-build
	@echo "Starting oxo-flow-web on :3000 and frontend on :5173..."
	@trap 'kill 0' EXIT INT TERM; \
	cd frontend && npm run dev & \
	cd crates/oxo-flow-web && cargo run -- --port 3000

## List human contributors from git history (excludes bots and AI tools).
contributors:
	@echo "Human contributors (from git log):"
	@git log --format="%aN" --all | grep -v "Claude\|noreply\|bot\|Copilot" | sort -u

# ── Desktop packaging (docs/guide/src/how-to/desktop-app.md) ──────────────
# Single source (#556): bump-version.sh --print is the one implementation.
VERSION := $(shell bash scripts/bump-version.sh --print)

# The SPA build output is copied into the CLI crate so the bundle carries it
# without ".." resource paths (cargo-bundle mangles those). Frontend must be
# built first — assets are gitignored build artifacts.
bundle-static:
	@cd frontend && npm run build
	@rm -rf crates/oxo-flow-cli/static
	@cp -r crates/oxo-flow-web/static crates/oxo-flow-cli/static

# Native-window desktop shell (wry + tao) around the embedded web server.
# Lives outside the cargo workspace (GUI toolchains; see crates/
# oxo-flow-desktop/Cargo.toml), so it builds with its own invocation.
bundle-desktop:
	@cd frontend && npm run build
	cd crates/oxo-flow-desktop && cargo build --release
	@echo "→ crates/oxo-flow-desktop/target/release/oxo-flow-desktop"

# Same packaging path as the release CI (scripts/package-macos-app.sh): the
# bundle executable is the desktop shell itself, not the CLI binary.
bundle-macos: bundle-static bundle-desktop
	bash scripts/package-macos-app.sh '' "v$(VERSION)" dist

bundle-deb: bundle-static
	cd crates/oxo-flow-cli && cargo bundle --release --format deb

bundle-rpm: bundle-static
	cd crates/oxo-flow-cli && cargo bundle --release --format rpm

bundle-appimage: bundle-static
	cd crates/oxo-flow-cli && cargo bundle --release --format appimage

## List available targets with their descriptions (kept at the bottom so the
## default goal stays `ci`).
help:
	@awk 'BEGIN { desc = "" } \
		/^## / { d = substr($$0, 4); desc = (desc == "" ? d : desc " " d); next } \
		/^[a-zA-Z][a-zA-Z0-9_-]*:/ { \
			if (desc != "") { name = $$1; sub(/:.*/, "", name); printf "  %-24s %s\n", name, desc } \
			desc = "" }' $(firstword $(MAKEFILE_LIST))
