# Evidence and record index

This directory holds the project's evidence and record documents. The
user-facing narrative lives in [`README.md`](../../README.md),
[`ROADMAP.md`](../../ROADMAP.md) and
[`docs/guide/src/vision.md`](../guide/src/vision.md); this index is the map
of the records behind those summaries.

Labels: `[gate]` pinned by `make ci`; `[canonical]` the current record for
its endpoint; `[historical]` superseded but retained because it is cited or
has provenance value; `[current]` added in the working tree.

Superseded documents are removed from the tree to keep it readable; they
remain retrievable with `git log -- <path>` and `git show <commit>:<path>`.

## 1. Pre-registration and governance — `preregistration/`

- `[gate]` [`README.md`](preregistration/README.md) — governance index and honest status ledger
- [`PR-01-outcomes-and-statistical-models.md`](preregistration/PR-01-outcomes-and-statistical-models.md)
- [`PR-02-case-rules.md`](preregistration/PR-02-case-rules.md)
- [`PR-03-fixed-manifests.md`](preregistration/PR-03-fixed-manifests.md)
- [`PR-04-leakage-and-custody.md`](preregistration/PR-04-leakage-and-custody.md)
- `[gate]` [`PR-05-reviewer-signoff.md`](preregistration/PR-05-reviewer-signoff.md) — reviewer sign-off, PENDING
- [`PR-06-publication-decision-rule.md`](preregistration/PR-06-publication-decision-rule.md)
- [`AMENDMENTS.md`](preregistration/AMENDMENTS.md) — the amendment log

## 2. Governed campaigns

- AI synthesis ablation v1 (judge v1, 2026-11-28) — `[gate]` [`audits/ai-synthesis-ablation-governed-2026-11-28.md`](audits/ai-synthesis-ablation-governed-2026-11-28.md)
- AI synthesis ablation v2 (intent set v2) — `[gate]` [`audits/ai-synthesis-ablation-v2-20261129-194255.md`](audits/ai-synthesis-ablation-v2-20261129-194255.md)
- AI synthesis ablation v3 (held-out, three providers) — `[current]` [`audits/ai-synthesis-ablation-v3-20261201-010115.md`](audits/ai-synthesis-ablation-v3-20261201-010115.md)
- v3 intent audit — [`audits/data/intents-v3-audit-2026-11-30.md`](audits/data/intents-v3-audit-2026-11-30.md)
- BioType truth-set governed pre-sign-off — `[gate]` [`audits/biotype-truth-set-governed-2026-11-27.md`](audits/biotype-truth-set-governed-2026-11-27.md)
- BioType post-review erratum — [`audits/biotype-truthset-governed-erratum-2026-11-28.md`](audits/biotype-truthset-governed-erratum-2026-11-28.md)
- Cross-architecture governed campaign — `[gate]` [`audits/cross-arch-provenance-governed-2026-11-27.md`](audits/cross-arch-provenance-governed-2026-11-27.md)
- Import declared-artifact equivalence — `[gate]` [`audits/import-equivalence-2026-11-19.md`](audits/import-equivalence-2026-11-19.md)
- Real-world import execution-equivalence — [`audits/import-execution-realworld-2026-11-27.md`](audits/import-execution-realworld-2026-11-27.md)
- First execution-equivalence triplet — [`audits/execution-equivalence-2026-11-21.md`](audits/execution-equivalence-2026-11-21.md)
- Metadata-contract truth set — [`audits/metadata-contracts-2026-11-25.md`](audits/metadata-contracts-2026-11-25.md)
- Re-entry cohort replay — [`audits/reentry-2026-11.md`](audits/reentry-2026-11.md)

## 3. Historical operational measurements (superseded, cited)

- Non-governed AI ablation run — [`audits/ai-synthesis-ablation-2026-11-26.md`](audits/ai-synthesis-ablation-2026-11-26.md)
- BioType first and broadened runs — [`audits/biotype-truth-set-2026-11-19.md`](audits/biotype-truth-set-2026-11-19.md), [`audits/biotype-truth-set-2026-11-20.md`](audits/biotype-truth-set-2026-11-20.md)
- Cross-arch first observation and container run — [`audits/cross-arch-provenance-2026-11-19.md`](audits/cross-arch-provenance-2026-11-19.md), [`audits/cross-arch-provenance-container-2026-11-20.md`](audits/cross-arch-provenance-container-2026-11-20.md)
- First typed pipeline — [`audits/typed-pipeline-evidence-2026-11-20.md`](audits/typed-pipeline-evidence-2026-11-20.md)
- Scientific preflight catalog audit — [`audits/scientific-preflight-2026-11.md`](audits/scientific-preflight-2026-11.md)
- Single-node Kubernetes campaign — [`audits/kubernetes-live-campaign-2026-11-24.md`](audits/kubernetes-live-campaign-2026-11-24.md)
- Linux qualification wave — [`audits/linux-qualification-2026-11-24.md`](audits/linux-qualification-2026-11-24.md)
- Range I/O and staging — [`audits/range-io-staging-2026-11-19.md`](audits/range-io-staging-2026-11-19.md)
- #1445 remediation synthesis — [`audits/foundation-remediation-2026-11-28.md`](audits/foundation-remediation-2026-11-28.md)
- Fixture contract inventory — [`audits/fixture-contract-inventory.md`](audits/fixture-contract-inventory.md)
- 0.32.0 final deployment qualification — [`audits/final-deployment-2026-11-26.md`](audits/final-deployment-2026-11-26.md)
- AI provider live matrix — [`audits/ai-provider-live-matrix-2026-11-26.md`](audits/ai-provider-live-matrix-2026-11-26.md)

## 4. Infrastructure, security and release audits

- `[gate]` [`audits/industrial-scientific-audit-ledger.md`](audits/industrial-scientific-audit-ledger.md) — the living audit ledger
- `[current]` [`audits/release-readiness-2026-12-03.md`](audits/release-readiness-2026-12-03.md) — release-readiness audit
- [`audits/postgres-ledger-2026-11-19.md`](audits/postgres-ledger-2026-11-19.md) — storage abstraction, live measurement
- [`audits/postgres-two-instance-2026-11-26.md`](audits/postgres-two-instance-2026-11-26.md) — multi-instance / crash campaign
- [`audits/kubernetes-image-render-2026-11-25.md`](audits/kubernetes-image-render-2026-11-25.md)
- [`audits/kubernetes-multinode-2026-11-26.md`](audits/kubernetes-multinode-2026-11-26.md)
- `[current]` [`audits/kubernetes-live-matrix-2026-12-07.md`](audits/kubernetes-live-matrix-2026-12-07.md) — kind live matrix (OPT-18): PVC, image mode, cancel reconciliation, crash-recovery re-attach, three-node NFS PVC; harness [`scripts/live/kubernetes/kind-live-matrix.sh`](../../scripts/live/kubernetes/kind-live-matrix.sh), raw log [`audits/data/kubernetes-live-matrix-2026-12-07/harness.log`](audits/data/kubernetes-live-matrix-2026-12-07/harness.log)
- [`audits/cloud-cli-accuracy-2026-11-26.md`](audits/cloud-cli-accuracy-2026-11-26.md)
- [`audits/tencent-batch-live-2026-11-26.md`](audits/tencent-batch-live-2026-11-26.md)
- [`audits/cloud-live-campaigns-todo-2026-11-26.md`](audits/cloud-live-campaigns-todo-2026-11-26.md)
- `[gate]` [`audits/cost-budget-enforcement-2026-11-26.md`](audits/cost-budget-enforcement-2026-11-26.md)
- [`audits/userns-isolation-2026-11-27.md`](audits/userns-isolation-2026-11-27.md)
- [`audits/isolation-composition-2026-12-06.md`](audits/isolation-composition-2026-12-06.md) — cgroup v2 + per-run uid composition (OPT-20 prototype) design and live acceptance

## 5. Publication-facing plans and status reports — `plans/`

- `[gate]` [`plans/industrial-scientific-implementation-plan.md`](plans/industrial-scientific-implementation-plan.md)
- `[gate]` [`plans/linux-server-validation-protocol.md`](plans/linux-server-validation-protocol.md)
- `[gate]` [`plans/2026-11-26-cost-budget-enforcement.md`](plans/2026-11-26-cost-budget-enforcement.md)
- `[gate]` `plans/cohort-scaling-report.md`, `plans/hardware-scaling-report.md`, `plans/statistical-benchmark-report.md`, `plans/sus-survey-report.md`

## 6. Design specifications — `specs/`

- [`specs/industrial-scientific-roadmap.md`](specs/industrial-scientific-roadmap.md) — the research proposal
- [`specs/2026-08-09-ai-native-cli-design.md`](specs/2026-08-09-ai-native-cli-design.md) — the AI-native CLI design

## 7. Committed evidence data — `audits/data/`

Each governed campaign has its sanitized JSON/manifest evidence here:
AI-ablation v1/v2/v3 statistics, rubric and mechanism evidence, intent
audits, BioType truth-set results/decision/clustering, cross-arch campaign
records, applied-repair evidence, execution-equivalence records, and the
interpretation-recovery corpus. `eval-tests` scans this tree for absolute
host paths, so evidence must stay sanitized.

## 8. Evaluation pre-registrations and plans — `eval/frontier/`

- [`README.md`](../../eval/frontier/README.md) — harness and judging semantics
- [`GOVERNED_CAMPAIGN_PRE_REGISTRATION_2026-11-28.md`](../../eval/frontier/GOVERNED_CAMPAIGN_PRE_REGISTRATION_2026-11-28.md) — v1 pre-registration
- [`GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md`](../../eval/frontier/GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md) — v2 pre-registration
- [`GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md`](../../eval/frontier/GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md) — v3 pre-registration
- [`intents-v3-design.md`](../../eval/frontier/intents-v3-design.md)
- [`PILOT_FINDINGS.md`](../../eval/frontier/PILOT_FINDINGS.md)
- `[current]` [`GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`](../../eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md) — stable-provider plan (plan only)

## 9. Removed superseded records

The May–August 2026 implementation plans and design specifications that had
been fully shipped or superseded, and the two superseded provider
verification records, were removed from the tree to keep it readable. They
remain in git history:

`plans/2026-05-18-oxo-flow-optimizations.md`,
`plans/2026-08-14-static-plan-executors.md`,
`plans/2026-08-14-web-p0-execution-truth.md`,
`plans/2026-08-14-web-p2-graphical-editor.md`,
`plans/2026-08-14-web-p3-ai-assistant.md`,
`specs/2026-05-18-oxo-flow-optimizations-design.md`,
`specs/2026-08-14-cloud-staging-pairs-reentry-design.md`,
`specs/2026-05-18-circrna-pipeline-design.md`,
`specs/2026-08-14-static-plan-executors-design.md`,
`specs/2026-08-14-web-evaluation-design.md`,
`specs/2026-08-14-web-full-lifecycle-design.md`,
`specs/2026-05-16-non-shell-support-design.md`,
`specs/2026-05-16-resource-management-review.md`,
`specs/2026-05-16-transform-operator-design.md`,
`specs/2026-05-25-multi-user-web-system-design.md`,
`specs/2026-06-13-oxo-flow-v0.8-architecture-design.md`,
`specs/2026-06-13-oxo-flow-v0.9-ai-companion-design.md`,
`audits/csu-proxy-live-verification.md`.
