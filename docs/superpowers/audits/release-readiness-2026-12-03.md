# Release-readiness audit (2026-12-03)

**Status: audit record.** This closes the documentation side of L5 of
[#1445](https://github.com/Traitome/oxo-flow/issues/1445) (code/docs/
performance/product readiness after L0–L4). **No tag or release is created
by this audit; the release decision remains with the maintainer.** Every
claim below points to a gate or a committed artifact; nothing is asserted
from memory.

## Code

- **Full gate:** `make ci` exits 0 on the merged v3-deliverable tree
  (commit `0267b88b`, 2026-12-03) and on this audit's own tree (recorded in
  the PR's local gate run; the remote `Test (fmt, clippy, test)` job runs
  the same suite). The suite includes `fmt`, `clippy --workspace
  --all-targets -D warnings`, the production-`unwrap` tripwire, the full
  workspace test run, schema/skill/version drift, audit/deny, the
  documentation-claims gate, docs/docs-lint, eval tests, provenance and
  report regeneration gates, the frontend lint/typecheck, and the
  extension package gate.
- **Version:** `0.32.0` across the workspace, CLI, desktop and VS Code
  extension (the `version-check` gate).
- **Open work:** the only open issue is **#172** (the standing gold-set
  human-verification marker, never closed by design); open PRs are limited
  to this audit's PR. All campaign handoffs (#1470, #1475, #1476, #1477,
  #1486, #1471, #1490, #1500) are closed.
- **Structural refactors:** the #1490 P2/P3 items landed with independent
  whole-diff reviews (run, format, shared SQL, CLI main, cluster driver,
  cluster command; frontend typecheck + unwrap tripwire; SPA hooks), and a
  retroactive review of the ten previously unreviewed PRs found eight
  sound and two documentation/preview concerns, both fixed.

## Documentation

- **Claims:** `python3 scripts/check-doc-claims.py` passes with **32 claims
  / 108 assertions**, including `evidence.v3_ablation`, which derives the
  README/ROADMAP/AGENTS v3 numbers from the committed frozen-instrument
  statistics.
- **Markdown:** `make docs-lint` reports zero issues; `make docs` (rustdoc
  with `-D warnings`) is part of `make ci`.
- **Documentation-review campaign:** commit `6cec4363` ("docs: resolve
  documentation-review campaign findings") repaired the catalogued
  guide/README/ROADMAP/extension findings; the knowledge examples were
  refreshed after the 2026-12-01 refresh (`ae8c5686`), and the v3 report
  plus the stable-provider test plan were added.

## Performance

- **Benchmark inventory:** `bench-docs-check` derives `BENCHMARKS.md` from
  the `[[bench]]` targets and registration sites; the negative-control
  tests run first.
- **Regression policy:** `.github/workflows/bench.yml` runs weekly/on
  dispatch with a same-host baseline comparison; `make bench-baseline` /
  `make bench-compare` apply the same policy locally. The honest limits
  (architecture, runtime, variance) are documented in
  `crates/oxo-flow-core/benches/BENCHMARKS.md`.
- **Unsourced numbers:** the claims gate's
  `performance.no_unsourced_absolutes` assertion passes; no absolute
  performance claim is present without a committed source.

## Product (AI synthesis evidence)

- The v3 held-out multi-provider campaign is executed, analyzed, and
  committed (`docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md`
  plus sanitized evidence). The pre-registered per-provider primary is
  null; the pooled secondary and sensitivities are labelled as such.
- The post-hoc mechanism diagnosis shows the campaign was dominated by
  provider/proxy infrastructure failures (215/432 engine-arm cells), with
  Arm C carrying more than Arm B; the report states that the ITT numbers
  are **not** capability estimates and that a stable-provider systematic
  run is required for that question. The plan is committed at
  `eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`.
- The rubric sensitivity appendix was executed and **failed its control
  validity check**; per the frozen protocol it reports no arm comparison
  and is descriptive only. It was not re-run or tuned.
- No equivalence, superiority, or publication claim is made; PR-05
  remains pending.

## Residual list (explicit)

1. **External statistical-auditor review and PR-05 sign-off:** pending.
   Internal independent-agent reviews do not substitute; no confirmatory
   or publication-ready label may be applied.
2. **#172 gold-set human verification:** pending (standing marker; the
   machine-side checks pass).
3. **Capability question:** requires the stable-provider systematic run
   (plan committed); v3 ITT numbers must not be reused as capability
   estimates.
4. **Harness recording gap:** engine-arm terminal causes were only in
   `cli.log` in v3; future harness versions must record a sanitized
   terminal-cause category per cell (specified in the plan).
5. **Review records:** independent reviews happened in-session and are
   summarized in the reports/PRs; full reviewer transcripts are not
   committed artifacts.
6. **Release artifacts:** this audit does not re-run packaging or
   publishing; the channels are unchanged from the v0.32.0 release
   process.

## Verdict

Engineering release gates are green on the audited tree; the residual list
above is the honest boundary. **Release-ready from the engineering-gate
perspective, with scientific claims limited to what the evidence supports.
The tag v0.32.0 was created and released after
this audit (see the release-state note above).**

## Documentation consolidation (2026-12-03)

- **README:** the research-program and design-principles sections were
  compressed from ~16 KB of dense prose to ~1.5 KB of summary plus links;
  every numeric claim remains present and is bound by `claims-check`.
- **Record index:** `docs/superpowers/README.md` is the single index of
  canonical records. Eighteen superseded May–August 2026 plans/specs and
  the superseded provider-verification record were removed from the tree;
  git history retains them, and the index lists the removals.
- **Guide hygiene:** 18 out-of-tree audit links now use absolute GitHub
  URLs, four broken anchors were fixed, and `mkdocs build --strict` exits
  0. A stale `:0.29` example and the inert-plugin note were corrected.
- **Accuracy:** the v3 results were added to `vision.md`, `ai-eval.md`
  (with the layer-(d) definition), and the stale `eval/frontier/README.md`
  claim that "no v3 campaign has run" was removed; the repair-status
  contradictions in `ai-eval.md`/`ai-cli.md` were corrected to the
  verified-repair loop.
- **Verbosity:** the cluster-backend table, execution-backends,
  PostgreSQL campaign narratives (deploy modes / web architecture / web
  API), import, diagnostics, template, AI-CLI, and gallery boilerplate
  were condensed to one canonical statement plus links.

**Release state.** v0.32.0 was tagged and released on 2026-12-03 after
this audit (release run `47123321086`, all jobs green). Verified channels:
the GitHub Release carries 28 assets, crates.io reports 0.32.0 for
`oxo-flow-core` / `oxo-flow-ai` / `oxo-flow-web` / `oxo-flow-cli`, Open VSX
reports 0.32.0, the GHCR release images published, and the versioned docs
deployed with the 17-card landing page.
