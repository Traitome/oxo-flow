# Rubric control calibration (exploratory; controls only)

- Run mode: `dry_run`
- Recorded: 2026-12-06T14:36:02+00:00
- Format: `oxo-flow.rubric-calibration/v1`
- Protocol: `rubric_calibration_protocol.json` (sha256 `sha256:6b604a0ff9e8c9743c482f8d487a493bbf9abc8052cf267a14f044f75264a891`)
- Rubric prompt sha256: `sha256:28880e0c1065b54af32d6cf13b5afbb76e1f3992018c1411f741991f1dc815e1` (byte-identical to the v3 appendix prompt; not reworded)
- Seeds: order 20261206, bootstrap 20261202 (2000 resamples)
- Raters: DeepSeek, GLM (fixed; cross-alias rule kept, controls have no generating alias)

## Corpus

- Manifest: `control_corpus.json` (sha256 `sha256:3fe389f6241e3edb64878041cdcfab8e79d3abcbe38549616897ab212be7dbc8`)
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
| controls/neg_qc_param_corruption.oxoflow | negative_control | negative | qc-bbduk-phix |
| controls/neg_rnaseq_missing_quant.oxoflow | negative_control | negative | rnaseq-rsem-star |
| controls/neg_wgbs_wrong_aligner.oxoflow | negative_control | negative | meth-bwameth-methylkit |

## Call plan

- Nominal calls: 24 (12 controls x 2 raters); worst-case ceiling 96 with the frozen retry budgets

## Verdict

- Outcome: `not_executed_dry_run`
- do_not_score_arms: True
- DRY RUN: no provider call was made and no control was scored. This evidence validates the frozen protocol, corpus hashes, rater prompts, and call plan only.

- No arm comparison: This calibration scores CONTROLS ONLY. No campaign workflow is scored here and no arm comparison is reported anywhere in this evidence, regardless of the verdict.
- The rubric is exploratory and NOT independent (the raters share the generators' service/family); it never replaces the deterministic layer (d).

## Limitations

- Raters share the generators' service/family; the rubric is EXPLORATORY and NOT independent and cannot exclude shared-family bias.
- The rubric scores the workflow text, not execution; the deterministic layer (d) remains the campaign's primary outcome and this calibration never replaces it.
- This calibration runs controls ONLY: it produces no arm comparison, and a pass verdict licenses arm scoring under the frozen rubric without making the rubric a primary or capability outcome.
- Missing control ratings are never imputed; a run with missing ratings is invalid and must be re-executed under the same frozen protocol.
- The human expert spot-check (§7) remains unavailable; when an expert is available their spot-check applies to the ARM scoring run, not this calibration.
