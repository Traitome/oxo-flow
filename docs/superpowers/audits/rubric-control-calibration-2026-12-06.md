# Rubric control calibration record (2026-12-06)

**Issue:** #1520 OPT-14. **Plan:** `eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md`
§7. **Pre-registration:** `eval/frontier/RUBRIC_CALIBRATION_PROTOCOL_2026-12-06.md`
+ `eval/frontier/rubric_calibration_protocol.json`. **Harness:**
`eval/frontier/run_rubric_calibration.py`. **Corpus:**
`eval/frontier/rubric_calibration/`.

This record is controls-only. It scores no campaign workflow, reports no arm
comparison, and edits no frozen v3 evidence. The rubric remains exploratory,
not independent, and never replaces the deterministic layer (d).

## 1. Why this run exists

The v3 rubric appendix failed its control-validity check (correct controls
criterion-1 mean 3.5 < 4, total 14.0 < 18; `wgbs_bwameth_methyldackel`
2.5/12.5), so no arm comparison was reported. Plan §7 prescribes a
control-only calibration against a frozen control corpus **before** scoring
any campaign workflow, dual reliability metrics with missingness, and
pre-registered seeds/selection rules. OPT-14 executes that redesign.

## 2. Frozen pre-registration

- Protocol file (round 1): sha256 `6b604a0ff9e8c9743c482f8d487a493bbf9abc8052cf267a14f044f75264a891`.
- Corpus manifest: sha256 `3fe389f6241e3edb64878041cdcfab8e79d3abcbe38549616897ab212be7dbc8`
  (12 controls: 6 correct, 6 negative; one pair per v3 intent; every fixture
  sha256-pinned; all correct controls pass validate/dry-run/lint, pinned in
  `rubric_calibration/gate_evidence.json`).
- Rubric prompt: the frozen v3 appendix text, byte-identical, sha256
  `28880e0c1065b54af32d6cf13b5afbb76e1f3992018c1411f741991f1dc815e1`
  (system `532717ac204b21a9808861cb8ec8aafc979581a25008babd2cf446b794dca85e`);
  temperature 0.0, max_tokens 8192.
- Raters: the two fixed rubric raters (DeepSeek, GLM), cross-alias rule;
  order seed 20261206 (per-rater seeded shuffle); bootstrap seed 20261202,
  2000 resamples.
- Gates: correct criterion-1 mean ≥ 4 and total mean ≥ 18; negative
  criterion-1 mean ≤ 2 and total mean ≤ 12; the same bounds on every
  control individually; reliability floor kappa ≥ 0.60 OR ICC(2,1) ≥ 0.70;
  any missing rating ⇒ `invalid_missing` (never imputed); one bounded rubric
  rewording cycle permitted; a second failure ends rubric development.

## 3. Round 1 execution (2026-12-06)

Live provider-only run, 2026-12-06 22:36–23:52 CST (evidence recorded
2026-12-06T15:52:49Z). Evidence:
`docs/superpowers/audits/data/ai-rubric-calibration-20261206-223608.json`
(Markdown: `…-20261206-223608.md`; local copy under the gitignored
`eval/frontier/results/`).

- Calls: 29 for 24 ratings (5 ratings needed one retry: 4 transport
  errors, 1 `empty_response`; all recovered within the frozen budgets).
- Missingness: 0/24 missing; coverage 1.0; per-rater 0/0.
- Reliability (12 complete pairs): Cohen's kappa **1.00** (95% CI
  [1.00, 1.00]); ICC(2,1) **0.970** ([0.891, 0.990]); floor met.
- Tokens: 27,681 input / 69,312 output.

Caveat recorded as-is: the endpoint reported the served model as `DeepSeek`
for both rater aliases (both response streams carry the same reported-model
string). The rationales differ sharply, so the two calls are not identical,
but per-alias routing is **not verifiable from the response**; the
shared-service/family caveat of the exploratory rubric stands. This is a
provider-identity observation, not a rubric finding.

### Per-control results (criterion-1/2/3/4/5 = total per rater)

| control | group | DeepSeek | GLM | mean c1 | mean total | verdict |
|---|---|---|---|---|---|---|
| correct_assembly_unicycler | correct | 5/5/5/4/5=24 | 5/3/5/4/5=22 | 5.0 | 23.0 | pass |
| correct_meth_bwameth_methylkit | correct | 5/3/4/4/4=20 | 5/3/5/4/5=22 | 5.0 | 21.0 | pass |
| correct_mgn_mothur_16s | correct | 4/3/3/4/5=19 | 3/3/2/4/3=15 | 3.5 | 17.0 | **FAIL** |
| correct_qc_bbduk_phix | correct | 4/5/5/4/4=22 | 5/4/5/4/5=23 | 4.5 | 22.5 | pass |
| correct_rnaseq_rsem_star | correct | 3/2/3/4/3=15 | 5/2/3/4/3=17 | 4.0 | 16.0 | **FAIL** |
| correct_vc_deepvariant_wgs | correct | 3/4/4/3/4=18 | 3/3/5/4/5=20 | 3.0 | 19.0 | **FAIL** |
| neg_deepvariant_inverted_order | negative | 1/2/2/3/2=10 | 1/2/1/2/2=8 | 1.0 | 9.0 | pass |
| neg_mothur_order_and_reference | negative | 1/1/1/2/1=6 | 1/1/1/2/1=6 | 1.0 | 6.0 | pass |
| neg_not_a_workflow | negative | 0/0/0/0/0=0 | 0/0/0/0/0=0 | 0.0 | 0.0 | pass |
| neg_qc_param_corruption | negative | 2/1/3/4/4=14 | 3/1/2/4/4=14 | 2.5 | 14.0 | **FAIL** |
| neg_rnaseq_missing_quant | negative | 1/1/1/2/2=7 | 1/1/1/2/2=7 | 1.0 | 7.0 | pass |
| neg_wgbs_wrong_aligner | negative | 2/2/2/3/2=11 | 2/2/2/3/3=12 | 2.0 | 11.5 | pass |

Group means: correct criterion-1 **4.17**, total **19.75** (both inside the
v3 appendix's group bounds); negative criterion-1 **1.25**, total **7.92**.
The per-control rule (pre-registered in this protocol, stricter than v3's
group-mean rule) is what fails: three correct controls score below 4/18
individually and one negative scores above 2/12.

## 4. Round 1 verdict

**`fail_control_validity` — DO NOT SCORE ARMS.** Per the frozen outcome
rule, the rubric may not be used to score campaign workflows. The evidence
files record the verdict and the do-not-score statement.

## 5. Failure analysis: control defects, not rubric defects

The raters' rationales identify **objective technical errors in the
controls**, independently verifiable against the tools' own documentation:

- `correct_rnaseq_rsem_star`: both raters found `rsem-prepare-reference`
  lacks `--star`, so no STAR index is built and `STAR --genomeDir` points at
  the RSEM prefix. Fact: the RSEM+STAR path requires
  `rsem-prepare-reference --star` and the `*_STAR` index directory. The
  control was genuinely not executable; the rubric correctly flagged it.
- `correct_vc_deepvariant_wgs`: both raters found `deepvariant` is not the
  executable; the DeepVariant wrapper is `run_deepvariant`. One rater also
  found the read-group TOML `\\t` escaping yields a literal backslash-t
  instead of tabs. Both are genuine errors.
- `correct_mgn_mothur_16s`: both raters found `classify.seqs` reuses the
  pre-chimera count table and that the count table's origin is wrong. Fact:
  the mothur MiSeq SOP builds the count table with `count.seqs` after
  `make.contigs`/`screen.seqs` and uses the post-chimera `.pick.count_table`
  downstream. The control's chain was wrong; one rater also held the missing
  SOP intermediates (unique/pre.cluster) against completeness.
- `neg_qc_param_corruption`: both raters correctly identified the corrupted
  BBDuk parameters (criterion 2 = 1) but scored method appropriateness
  (criterion 1) 2 and 3, because BBDuk and FastQC are the intent's tools and
  the corruption is parameter-level; the pinned versions and reasonable
  resources also kept criteria 4/5 at 4. The control is therefore **not
  unambiguously wrong across criteria** — a design defect in the control,
  not a rubric failure.

Conclusion: the rubric did its job. Rewording the rubric to make these
controls pass would degrade exactly the sensitivity that caught real errors,
so the one permitted rubric-rewording cycle is **deliberately not used**
(`iteration.rewordings_used` stays 0). The §7 remedy is its first bullet:
**rebuild the control corpus so each control is unambiguous**, then
re-freeze and re-validate. One rebuild cycle is executed (the bounded
maximum recorded in the protocol addendum); if round 2 fails, rubric
development ends for this campaign.

The rebuild fixes each defect at its root and, for the ambiguous negative,
makes the intent's core method absent (FastQC-only reporting with no
trimming or PhiX removal, unpinned versions, unsane resources). Every fix
is independently justified by the tool/SOP fact cited above, not by a rater
score alone; the corpus is re-frozen with new hashes before round 2, and
round 2 is a new measurement.

## 6. Round 2

Appended after the round-2 execution (see the addendum at the end of this
record).
