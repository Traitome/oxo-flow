# Rubric control calibration (exploratory; controls only)

- Run mode: `live`
- Recorded: 2026-12-06T17:19:02+00:00
- Format: `oxo-flow.rubric-calibration/v1`
- Protocol: `rubric_calibration_protocol.json` (sha256 `sha256:d211a83f3cf85aee55534d3e36431adbe21b17a23f75ad01dec13e8600ff24b7`)
- Rubric prompt sha256: `sha256:28880e0c1065b54af32d6cf13b5afbb76e1f3992018c1411f741991f1dc815e1` (byte-identical to the v3 appendix prompt; not reworded)
- Seeds: order 20261206, bootstrap 20261202 (2000 resamples)
- Raters: DeepSeek, GLM (fixed; cross-alias rule kept, controls have no generating alias)

## Corpus

- Manifest: `control_corpus.json` (sha256 `sha256:54af3176f944affae8b69215e850d0dc9ebe1b7577cb97ed2ab0895b60c2c66d`)
- Controls: 12 (6 correct / 6 negative); one positive and one negative per paired intent

| control | role | group | intent |
|---|---|---|---|
| controls/correct_assembly_unicycler.oxoflow | positive_control | correct | assembly-unicycler |
| controls/correct_meth_bwameth_methylkit.oxoflow | positive_control | correct | meth-bwameth-methylkit |
| controls/correct_mgn_mothur_16s.oxoflow | positive_control | correct | mgn-mothur-16s |
| controls/correct_qc_bbduk_phix.oxoflow | positive_control | correct | qc-bbduk-phix |
| controls/correct_rnaseq_rsem_star.oxoflow | positive_control | correct | rnaseq-rsem-star |
| controls/correct_vc_deepvariant_wgs.oxoflow | positive_control | correct | vc-deepvariant-wgs |
| controls/neg_deepvariant_inverted_order.oxoflow | negative_control | negative | vc-deepvariant-wgs |
| controls/neg_mothur_order_and_reference.oxoflow | negative_control | negative | mgn-mothur-16s |
| controls/neg_not_a_workflow.oxoflow | negative_control | negative | assembly-unicycler |
| controls/neg_qc_missing_trimming.oxoflow | negative_control | negative | qc-bbduk-phix |
| controls/neg_rnaseq_missing_quant.oxoflow | negative_control | negative | rnaseq-rsem-star |
| controls/neg_wgbs_wrong_aligner.oxoflow | negative_control | negative | meth-bwameth-methylkit |

## Call plan

- Nominal calls: 24 (12 controls x 2 raters); worst-case ceiling 96 with the frozen retry budgets

## Verdict

- Outcome: `invalid_missing`
- do_not_score_arms: True
- DO NOT SCORE ARMS: the calibration run is incomplete (2 missing control rating(s); raters DeepSeek, GLM; categories empty_response). Re-execute under the SAME frozen protocol and log the re-attempt; scores are never imputed.

- No arm comparison: This calibration scores CONTROLS ONLY. No campaign workflow is scored here and no arm comparison is reported anywhere in this evidence, regardless of the verdict.
- The rubric is exploratory and NOT independent (the raters share the generators' service/family); it never replaces the deterministic layer (d).

## Control gates

- Validity check: `failed`
- Failure reasons: missing_control_rating

| control | group | criterion 1 mean | total mean | verdict |
|---|---|---|---|---|
| controls/correct_assembly_unicycler.oxoflow | correct | 5.0000 | 24.0000 | pass |
| controls/correct_meth_bwameth_methylkit.oxoflow | correct | 4.5000 | 19.0000 | pass |
| controls/correct_mgn_mothur_16s.oxoflow | correct | 5.0000 | 24.5000 | pass |
| controls/correct_qc_bbduk_phix.oxoflow | correct | 5.0000 | 23.0000 | pass |
| controls/correct_rnaseq_rsem_star.oxoflow | correct | 5.0000 | 23.0000 | pass |
| controls/correct_vc_deepvariant_wgs.oxoflow | correct | n/a | n/a | FAIL |
| controls/neg_deepvariant_inverted_order.oxoflow | negative | 1.0000 | 7.0000 | pass |
| controls/neg_mothur_order_and_reference.oxoflow | negative | 1.5000 | 6.5000 | pass |
| controls/neg_not_a_workflow.oxoflow | negative | 0.0000 | 0.0000 | pass |
| controls/neg_qc_missing_trimming.oxoflow | negative | 1.0000 | 8.5000 | pass |
| controls/neg_rnaseq_missing_quant.oxoflow | negative | 1.0000 | 9.0000 | pass |
| controls/neg_wgbs_wrong_aligner.oxoflow | negative | 1.5000 | 12.0000 | pass |

- Correct controls: criterion-1 mean 4.9000 (>= 4); total mean 22.7000 (>= 18)
- Negative controls: criterion-1 mean 1.0000 (<= 2); total mean 7.1667 (<= 12)

## Reliability (complete control pairs)

- Complete pairs: 11
- Cohen's kappa: 1.0000 (95% CI [1.0, 1.0])
- ICC(2,1): 0.9815 (95% CI [0.9538271773224601, 0.9920384276364226])
- Floor met (kappa >= 0.6 OR ICC >= 0.7): True

## Missingness

- Rated: 22; missing: 2 (coverage 0.917)
- By rater: {'DeepSeek': 1, 'GLM': 1}
- By category: {'empty_response': 2}
- Policy: any missing control rating makes the run verdict invalid_missing (fail closed, scores never imputed); the run MAY be re-executed under this SAME frozen protocol and each re-attempt is logged in the dated record

## Selection effects

- Rule: the entire frozen control corpus; no sampling, no substitution, no post-hoc exclusion
- Candidates: 12; complete: 11
- Note: no campaign workflow is selected or scored by this calibration, so the v3 appendix's conditional-on-generation selection problem does not arise here; the next ARM scoring run must still report its own selection effects

## Provider usage

- Calls: 27; input tokens 34676; output tokens 93149

## Limitations

- Raters share the generators' service/family; the rubric is EXPLORATORY and NOT independent and cannot exclude shared-family bias.
- The rubric scores the workflow text, not execution; the deterministic layer (d) remains the campaign's primary outcome and this calibration never replaces it.
- This calibration runs controls ONLY: it produces no arm comparison, and a pass verdict licenses arm scoring under the frozen rubric without making the rubric a primary or capability outcome.
- Missing control ratings are never imputed; a run with missing ratings is invalid and must be re-executed under the same frozen protocol.
- The human expert spot-check (§7) remains unavailable; when an expert is available their spot-check applies to the ARM scoring run, not this calibration.
