# Systematic test plan for a stable-provider rerun (2026-12-03)

**Status: PLAN ONLY — not pre-registered, not executed, and not a claim.**
This document captures what must be measured systematically once the
operator has a stable model provider. It exists because the v3 held-out
campaign (report: `ai-synthesis-ablation-v3-20261201-010115.md`) was
dominated by provider/proxy instability, not by model capability.

## 1. Why this plan exists (the v3 lesson)

The v3 campaign completed 648/648 cells, but a post-hoc mechanism diagnosis
(`v3_mechanism_analysis.py`, `…-mechanism.json`) showed:

- **215 of 432 engine-arm cells never completed a model turn** for
  infrastructure reasons: 103 HTTP 504 gateway timeouts, 69 provider rate
  limits, 27 request-send failures, 1 bad-gateway, 15 harness timeouts;
  only 4 were max-round exhaustions and **zero** were extraction failures.
- The failures were **not balanced**: Arm C carried 114 vs Arm B's 101
  (per provider: DeepSeek 38 vs 30, GLM 39 vs 36, Qwen 37 vs 35), so the
  raw B-over-C direction is partly a provider artifact.
- Arm A's 92 "no TOML" failures include many at the frozen 8192-token
  budget, which can truncate thinking-style backends before the TOML.
- The harness records every engine-arm generation failure as
  `template exited 1`; the real cause is only in the gitignored `cli.log`.

Consequence: the v3 ITT numbers are valid for the pre-registered estimand
(under that provider), but they are **not capability estimates**, and the
campaign cannot answer "which arm/model is better" cleanly. A stable
provider plus the harness improvements below are prerequisites for that
question.

## 2. Objectives (in order)

1. Measure the pre-registered Arm B vs Arm C contrast at layer (d) with an
   infrastructure failure rate low enough not to confound it.
2. Measure per-alias capability (pass@1 conditional on a completed model
   turn) with comparable budgets across arms.
3. Decompose outcomes by judge layer (a–d), tier, and failure class.
4. Certify the rubric sensitivity appendix with controls that separate.
5. Keep every number machine-checkable from committed evidence.

Non-objective: "removing model failures." Content failures (no extractable
TOML, max rounds, wrong method steps) are **product/model behavior and must
be measured, not eliminated**. Only infrastructure failures (transport,
rate limit, gateway timeout, harness timeout) are to be removed.

## 3. Provider readiness gate (before any campaign cell)

Run a provider soak and record it; the campaign must not start until:

- **Availability:** ≥ 99.5% of ≥ 300 mixed-length probe calls succeed over
  ≥ 1 hour; zero unexplained connection resets.
- **Rate limits:** no HTTP 429 at the planned pacing for 300 consecutive
  calls; if the endpoint limits, lower concurrency/pacing and re-soak.
- **Long-generation stability:** p99 latency ≤ 50% of the per-call timeout;
  no HTTP 504/502 on calls producing ≥ 8k output tokens.
- **Capacity:** the endpoint sustains the campaign's call rate for ≥ 6 h.
- **Identity:** requested vs response `model` recorded; document whether the
  response field is trustworthy. The provider contract (not the response
  field) defines the alias.
- **Budget:** `max_tokens` high enough for thinking backends; use the same
  budget for all arms (proposed 16384, the engine-arm value in v3).

Soak evidence (sanitized counts/latencies, no endpoint or key) is committed
and cited by the pre-registration.

## 4. Harness upgrades (must land BEFORE the run; new hashes)

The v3 harness is frozen and reusable only as-is; a systematic run needs a
new harness version, re-pinned in a new pre-registration:

1. **Record the terminal cause per cell** in `result.json` (sanitized:
   `success | transport_504 | rate_limited | transport_send |
   transport_timeout | transport_other | max_rounds | no_toml | other`),
   derived from the CLI's last error line. Committed evidence must be
   self-describing without the gitignored `cli.log`.
2. **Record every attempt** (error class, usage, latency) and the retry
   policy actually applied.
3. **Provider health probes**: start-of-campaign, periodic (e.g., every 20
   cells), and end-of-campaign; abort and restart fresh if a contiguous
   outage makes the campaign uninterpretable (record both attempts).
4. **Uniform output budget across arms**, recorded in the evidence.
5. **Record the launch-time binary hash and mtime** in `results.json` at
   campaign start (v3 could only prove this forensically).
6. **Automatic integrity summary** in the campaign report: infrastructure
   failure rate per arm/provider, arm imbalance, and a warning when it
   exceeds the thresholds in §7.
7. Keep the frozen instrument unchanged unless a new pre-registration pins
   a new instrument hash.

## 5. Design

- Arms A/B/C and layer (d) as in v3; the only Arm B/C difference remains
  `--ai-contract-feedback`.
- Fresh held-out intent set (v4), authored and audited before any model
  sees it; do not reuse v3 (published).
- Three stable requested aliases; per-provider strata are the primary
  family; Holm over the fixed three-provider family.
- Seeds: R = 3 if budget allows (more discordant pairs per intent); freeze
  R in the pre-registration.
- Primary population: specified intents only; vague descriptive; ITT plus
  the frozen per-protocol rule. Add the mechanism diagnosis (terminal-cause
  classes) as a planned secondary, with the no-infrastructure paired view
  pre-specified rather than post-hoc.
- Power: before freezing, compute the minimum detectable difference for the
  planned N and R with the exact McNemar (the frozen instrument's exact
  binomial). Example target: a 10 percentage-point B-vs-C difference at a
  60% base rate; if 66 pairs/provider cannot reach 80% power, increase R or
  the intent count and record the calculation in the pre-registration.
- Acceptance requires the infrastructure failure rate per arm/provider
  ≤ 2% and arm imbalance ≤ 2 cells per provider; otherwise the run is an
  operational failure and is restarted (both attempts recorded).

## 6. What gets measured (the comprehensive matrix)

1. Primary: per-provider exact McNemar B vs C, Holm, α=0.05.
2. Secondary: pooled exact sign test over provider strata; van Elteren and
   asymptotic sensitivities.
3. Capability: conditional pass@1 per alias/arm (completed turns only),
   with tokens and wall time.
4. Layers (a)–(d) decomposition; guard-only and step-only blocks.
5. Failure taxonomy: infrastructure vs max-rounds vs no-TOML vs gate/
   fidelity/method misses, per arm/provider.
6. Per-tier rates; vague and all-cells sensitivities; intent-level
   collapse.
7. Resource measures: tokens, wall, nominal cost (never a bill); actual
   cash cost recorded separately.
8. Rubric appendix with a redesigned control corpus (see §7).
9. Reproducibility: hashes, cell plan, binary, fixture, instrument,
   provider soak, and a re-run of the analysis that reproduces the report.

## 7. Rubric redesign requirements

The v3 rubric failed its validity check: `wgbs_bismark_correct` reached
4.5/15.5 and `wgbs_bwameth_methyldackel` 2.5/12.5 against pre-registered
bounds of criterion-1 ≥ 4 and total ≥ 18 for correct controls, while the
negative controls separated cleanly. Before the next rubric run:

- Rebuild the control corpus so each correct control is unambiguously
  correct under the frozen criteria (and each negative unambiguously
  wrong); validate the controls with a provider-only calibration run and
  freeze the corpus before scoring any campaign workflow.
- Keep the cross-alias rater rule (never the generating alias; the two
  raters differ), blinding, the reliability floor (kappa ≥ 0.60 or
  ICC ≥ 0.70), and the human expert spot-check when available.
- Increase the ratable sample if budget allows; report missing ratings and
  selection effects explicitly.
- The rubric remains exploratory and not independent; it never replaces
  layer (d).

## 8. Evidence and records

- New pre-registration freezing fixture, harness, instrument, cell plan,
  provider soak, budgets, seeds, and the power calculation.
- Committed sanitized evidence: results/cells/stats/mechanism/rubric, all
  with the terminal-cause field and attempt history.
- Independent review of the pre-registration and the instrument before data
  collection; independent review of the final deliverable.
- `make ci` green; no tag or release without the operator's decision.

## 9. Explicit non-goals

- No claim of scientific correctness: layer (d) is a text proxy.
- No confirmatory or publication claim before PR-05 sign-off.
- No re-use of v3's ITT numbers as capability estimates.
- No provider substitution silently normalized away; any substitution is a
  reported limitation.
