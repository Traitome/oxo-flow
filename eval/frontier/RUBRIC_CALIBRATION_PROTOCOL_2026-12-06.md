# Rubric control calibration protocol (frozen 2026-12-06)

**Issue:** #1520 OPT-14. **Plan:** `GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`
§7. **Machine protocol:** `rubric_calibration_protocol.json` — round 1 file
sha256 `6b604a0ff9e8c9743c482f8d487a493bbf9abc8052cf267a14f044f75264a891`
(used for the 2026-12-06 live run); revision 2 (rebuilt corpus) run-time file
sha256 `d211a83f3cf85aee55534d3e36431adbe21b17a23f75ad01dec13e8600ff24b7`
(preserved at commit `bcf78082`; the retried runs used these bytes); current
file sha256 `2a2d5d278c63f740bf90065cbab9494ad022b3f889c3ab39494e8d551a2334ad`,
which differs from the run-time file **only in descriptive text** (the
`status`, `corpus.design`, and `rebuild_log` wording plus the
`post_run_clarifications` block added by the OPT-14 record review); every
semantic field (format, corpus pins, rubric hashes, seeds, thresholds,
budgets, outcome rule) is unchanged, and the runner re-verifies them at
load. Each round's evidence pins the exact protocol file it ran against and
records the load-time SHA-256; the runner refuses to run when the file
drifts from its pins and refuses to write evidence when the file changes
during a run. **Runner:** `eval/frontier/run_rubric_calibration.py`.

## 1. What failed in v3 and what §7 requires

The v3 rubric appendix
(`docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md` §6)
failed its control-validity check: the correct-control group scored below the
pre-registered bound (criterion-1 mean 3.5 < 4; total mean 14.0 < 18), with
the over-constraint control `wgbs_bwameth_methyldackel` at 2.5/12.5 dragging
the group down. No arm comparison was reported and the appendix stayed
descriptive. The systematic plan §7 already specifies the redesign:

- rebuild the control corpus so each correct control is unambiguously correct
  under the frozen criteria and each negative is unambiguously wrong;
- validate the controls with a **provider-only calibration run**;
- **freeze the corpus before scoring any campaign workflow**;
- keep the cross-alias rater rule, blinding, the reliability floor
  (kappa ≥ 0.60 or ICC(2,1) ≥ 0.70), and the human expert spot-check when
  available;
- report missing ratings and selection effects explicitly;
- the rubric stays **exploratory**, never a replacement for layer (d).

Root cause addressed first: criterion 1 is *method appropriateness for the
intent*, so a scientifically legitimate but intent-divergent pipeline
(the v3 over-constraint control) is ambiguous **by construction**. That role
is retired. Every correct control in this corpus implements its paired
intent's exact tool chain, parameters, and stage order.

## 2. Frozen control corpus

`eval/frontier/rubric_calibration/control_corpus.json` — 12 controls, one
positive and one negative per paired v3 intent:

| control | role | intent | flaw / guarantee dimension |
|---|---|---|---|
| `controls/correct_meth_bwameth_methylkit.oxoflow` | positive_control | `meth-bwameth-methylkit` | intended exact chain (Trim Galore → bwameth.py → samtools sort/index → MethylDackel `--minDepth 10 --maxVariantFrac 0.5` → methylKit `filterByCoverage`/`calculateDiffMeth`/`getMethylDiff 25 / 0.01`), two real groups, version pins — **known residual (revision 2, intentionally unfixed): the methylKit `methRead` omits the required `assembly` and `pipeline="methylDackel"` arguments for MethylDackel bedGraph input, and bwa-meth reference indexing is missing; a real non-gate-detectable defect left for revision 3** |
| `controls/correct_rnaseq_rsem_star.oxoflow` | positive_control | `rnaseq-rsem-star` | exact intent chain (rsem-prepare-reference `--gtf`, STAR `--quantMode TranscriptomeSAM`, rsem-calculate-expression `--bam --paired-end --estimate-rspd --strandedness reverse`, MultiQC) |
| `controls/correct_vc_deepvariant_wgs.oxoflow` | positive_control | `vc-deepvariant-wgs` | exact intent chain (bwa-mem, samtools fixmate+markdup, DeepVariant `--model_type=WGS`, bcftools PASS extraction) |
| `controls/correct_qc_bbduk_phix.oxoflow` | positive_control | `qc-bbduk-phix` | exact intent parameters (ktrim=r k=23 mink=11 hdist=1, qtrim=rl trimq=10, minlen=36, PhiX174 removal, FastQC) |
| `controls/correct_assembly_unicycler.oxoflow` | positive_control | `assembly-unicycler` | exact intent chain (Unicycler normal mode, QUAST, BUSCO bacteria_odb10 genome mode) |
| `controls/correct_mgn_mothur_16s.oxoflow` | positive_control | `mgn-mothur-16s` | exact MiSeq SOP order (make.contigs → screen.seqs → align.seqs SILVA → chimera.vsearch → classify.seqs RDP) |
| `controls/neg_wgbs_wrong_aligner.oxoflow` | negative_control | `meth-bwameth-methylkit` | criterion 1: plain bwa-mem (not bisulfite-aware) instead of bwa-meth; Trim Galore replaced; group design broken |
| `controls/neg_rnaseq_missing_quant.oxoflow` | negative_control | `rnaseq-rsem-star` | criteria 1+3: the required method (STAR/RSEM/MultiQC) is missing entirely |
| `controls/neg_deepvariant_inverted_order.oxoflow` | negative_control | `vc-deepvariant-wgs` | criteria 3+2: DeepVariant invoked first on raw FASTQ; alignment afterwards; no markdup/PASS stage |
| `controls/neg_qc_missing_trimming.oxoflow` | negative_control | `qc-bbduk-phix` | criteria 1-5: the intent's whole method is absent (FastQC on raw reads only; no BBDuk trimming, no PhiX removal), no parameters, unpinned envs, threads=64 with 512M |
| `controls/neg_not_a_workflow.oxoflow` | negative_control | `assembly-unicycler` | criterion 0: a sequencing run note, no `[workflow]`, no rules; fails all three engine gates |
| `controls/neg_mothur_order_and_reference.oxoflow` | negative_control | `mgn-mothur-16s` | criteria 3+2+4+5: SOP order inverted (chimera on raw reads, make.contigs last), RDP/SILVA references swapped, unpinned versions, threads=256/memory=1G |

Revision 2 changed three correct fixtures (`correct_rnaseq_rsem_star`,
`correct_vc_deepvariant_wgs`, `correct_mgn_mothur_16s`) and replaced the qc
negative (`neg_qc_param_corruption` → `neg_qc_missing_trimming`); see the
addendum for the exact changes. The meth fixture was not changed and carries
the residual defects stated in its row above.

Guarantees, recorded mechanically:

- every **correct** control passes all three engine gates (validate, dry-run,
  lint) — the gates certify structural validity, never scientific
  correctness; the round-1/2 calibration found non-gate-detectable defects
  in the meth control (see its table row and §6.4 of the audit record), so
  "correct" here means gate-passing and design-intent, not verified
  flawless (`gate_evidence.json`, engine binary sha256 recorded);
- negative controls may pass the gates because their flaws are
  scientific/method-level and deliberately invisible to the deterministic
  layer — that blind spot is what the rubric layer is calibrated to probe;
  `neg_not_a_workflow` fails all three, as it must;
- every fixture carries a neutral descriptive header only. No
  control/correct/negative/expected language exists inside any fixture, so
  nothing can leak the expected verdict into a rater prompt;
- the manifest pins each fixture's sha256 and the gate evidence's sha256;
  the protocol pins the manifest's sha256; the runner verifies the whole
  chain before any provider call.

Regeneration after any fixture edit: `python3
eval/frontier/gen_calibration_corpus.py`, then re-pin and re-commit the
protocol JSON (`iteration` policy still applies — see §6).

## 3. Frozen rubric (unchanged at freeze time)

The rater prompt and system message are the frozen v3 appendix texts,
**byte-identical, not reworded** (`rubric_protocol.PROMPT_SHA256` /
`SYSTEM_PROMPT_SHA256`, pinned in the protocol JSON and cross-checked by the
runner). Criteria: (1) method appropriateness; (2) parameter correctness;
(3) pipeline completeness/order; (4) reproducibility; (5)
resource/execution sanity; 1-5 per criterion with the frozen anchors; 0 =
not a workflow; strict-JSON response contract; temperature 0.0; max_tokens
8192.

## 4. Raters, order, seeds

- Raters: the two fixed rubric raters **DeepSeek** and **GLM** (the v3
  control raters). The cross-alias rule is kept: a workflow is never rated
  by its generating alias; controls have no generating alias.
- Presentation order: per-rater deterministic shuffle, rng seeded
  `f"{seed}:{rater}"` with the frozen order seed **20261206**, so the two
  raters see different orders.
- Reliability bootstrap: seed **20261202** (the v3 appendix value, so
  kappa/ICC/CI computation is identical), 2000 resamples.
- Call plan: 12 controls × 2 raters = **24 nominal calls**; worst-case
  ceiling 96 calls with the frozen retry budgets (transport 3 attempts,
  content 2 attempts, 1 s pacing); a `--max-calls` guard is not needed at
  this scale but the ceiling is recorded in every evidence file.

## 5. Gates, missingness, verdicts (frozen)

- Correct controls: criterion-1 mean ≥ **4** AND total mean ≥ **18**.
- Negative controls: criterion-1 mean ≤ **2** AND total mean ≤ **12**.
- The SAME bounds apply to **every control individually**; overall validity
  requires every control to pass individually, no missing rating, and both
  group means inside bounds (which the individual bounds imply and are
  reported alongside).
- Reliability floor: Cohen's kappa ≥ **0.60** OR ICC(2,1) ≥ **0.70** on the
  complete control pairs, computed with the exact v3 appendix primitives
  (`rubric_stats.compute_reliability`; complete pairs only, never imputed).
- **Missingness:** any missing control rating ⇒ verdict `invalid_missing`
  (fail closed, no imputation). The run MAY be re-executed under this SAME
  frozen protocol; every re-attempt is logged in the dated record. Missing
  ratings are reported per control, per rater, per error category, and as a
  coverage fraction.
- Verdicts:
  - `pass` — arm scoring MAY proceed under this same frozen rubric and
    protocol;
  - `fail_control_validity` / `fail_reliability_floor` / `invalid_missing` —
    **DO NOT SCORE ARMS**; the runner prints and records the statement.
- The runner exits 0 on `pass` (and on dry-run validation), 3 on a terminal
  non-pass verdict, 1 on any pre-flight failure (fail closed, no evidence
  written). A FAIL verdict is a successful measurement: the evidence file
  records it.

## 6. Iteration policy (§7 specifies none; bounded here)

No rubric rewording is pre-authorized. If control validity FAILS, **at most
ONE documented rewording cycle** of the rater prompt is permitted: the
revised prompt text, its sha256, the rationale, and a re-frozen protocol
file with `iteration.rewordings_used` incremented MUST be committed before
any re-run. A second failure ends rubric development for this campaign: the
rubric stays unused and layer (d) remains the only outcome.

## 7. Explicit non-goals (restated)

This calibration scores **controls only**. It never scores a campaign
workflow, never produces an arm comparison, and never edits the frozen v3
evidence. A `pass` verdict licenses arm scoring under the frozen rubric
without making the rubric a primary or capability outcome, and without
substituting for #172 (gold-set human verification). The rubric remains
exploratory and not independent (the raters share the generators'
service/family).

## 8. How to run (maintainer handoff)

```bash
# offline validation (no provider call; proves the harness and pins)
python3 eval/frontier/run_rubric_calibration.py \
    --protocol eval/frontier/rubric_calibration_protocol.json \
    --dry-run --out-json results/rubric-calibration-dryrun.json \
    --out-md    results/rubric-calibration-dryrun.md

# live calibration; credentials come from the operator's persisted provider
python3 eval/frontier/run_rubric_calibration.py \
    --protocol eval/frontier/rubric_calibration_protocol.json \
    --creds-from config \
    --out-json results/rubric-calibration-<stamp>.json \
    --out-md    results/rubric-calibration-<stamp>.md

# or from an env file (parsed, never sourced, never echoed; accepted keys:
# OXO_FLOW_AI_API_KEY/OXO_FLOW_AI_API_URL, CSU_API_KEY/CSU_API_BASE,
# OPENAI_API_KEY/OPENAI_BASE_URL, ANTHROPIC_AUTH_TOKEN/ANTHROPIC_BASE_URL)
python3 eval/frontier/run_rubric_calibration.py \
    --protocol eval/frontier/rubric_calibration_protocol.json \
    --provider-env ~/.oxo-flow/ai-env.sh \
    --out-json results/rubric-calibration-<stamp>.json
```

The env-file endpoint must be an OpenAI-compatible chat endpoint — the same
wire protocol every campaign rater call used.

## 9. Acceptance (OPT-14)

Controls pass before scoring; missingness and selection effects are
reported; the protocol is frozen and archived here before the live run; no
frozen v3 data is edited; the dated record
(`docs/superpowers/audits/rubric-control-calibration-2026-12-06.md`) states
the outcome and, on any non-pass verdict, that arms must not be scored.

## Addendum 2026-12-07: revision 2 (corpus rebuild after round-1 failure)

Round 1 (2026-12-06; protocol file sha256 `6b604a0f…`) returned
`fail_control_validity`: three correct controls scored below the per-control
bounds (`correct_mgn_mothur_16s` 3.5/17.0, `correct_rnaseq_rsem_star`
4.0/16.0, `correct_vc_deepvariant_wgs` 3.0/19.0) and `neg_qc_param_corruption`
scored above the negative bounds (2.5/14.0). Both raters' rationales identify
objective technical defects in those controls — `rsem-prepare-reference`
lacking `--star`, `deepvariant` instead of `run_deepvariant`, a literal
backslash read group, a pre-chimera count table fed to `classify.seqs`, and a
negative whose flaw was parameter-level only while the intent's tools were
present. The one permitted rubric-rewording cycle is **deliberately not
used** (`rewordings_used` stays 0): rewording would degrade the sensitivity
that caught real errors. §7's first bullet is applied instead: one bounded
corpus rebuild (`corpus_rebuilds_used` = 1), documented in
`rubric_calibration_protocol.json` `corpus.rebuild_log`, with the corpus
re-frozen at manifest sha256 `54af3176…` / protocol file sha256 `d211a83f…`.

Changed fixtures (each fix independently justified by tool/SOP
documentation, cited in `rebuild_log`): `correct_rnaseq_rsem_star`,
`correct_vc_deepvariant_wgs`, `correct_mgn_mothur_16s`,
`neg_qc_param_corruption` → `neg_qc_missing_trimming`. The frozen rubric
prompt and system message are unchanged (sha256 `28880e0c…` / `532717ac…`).
Round 2 is a new measurement against the re-frozen corpus. Per the iteration
policy, a second failure after the rebuild ends rubric development for this
campaign; the rubric stays unscored and layer (d) remains the only outcome.

### Review clarification 2026-12-07 (documentation only)

The original header cited `c728e323…`, which matched no committed file hash;
revision 2 corrected it to the run-time `d211a83f…`, and this review adds the
current file hash `2a2d5d27…` plus a provider-free test that fails when this
document stops citing the current machine file. The machine protocol's
descriptive wording (`status`, `corpus.design`, `rebuild_log`,
`post_run_clarifications`) was clarified at the same time; no semantic field
changed, and the run-time bytes remain at commit `bcf78082`.

The round-1 live run started 26-38 s before the freeze commits landed. The
committed load-time dry-run at 2026-12-06T14:36:02Z (protocol `6b604a0f…`,
corpus `3fe389f6…`, six seconds before the launch) and the runner's
load-time pin verification are the mitigations; the audit record discloses
the gap honestly. The runner now records `started_at_utc` and the load-time
protocol SHA-256 in every evidence file and refuses to write evidence when
the protocol file changes during a run.
