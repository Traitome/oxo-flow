# Rubric sensitivity appendix (exploratory)

- Status: `executed`
- Format: `oxo-flow.rubric-sensitivity/v1`
- Prompt SHA-256: `sha256:28880e0c1065b54af32d6cf13b5afbb76e1f3992018c1411f741991f1dc815e1`
- System prompt SHA-256: `sha256:532717ac204b21a9808861cb8ec8aafc979581a25008babd2cf446b794dca85e`
- Seeds: sample 20261202, order 20261202, bootstrap 20261202 (2000 resamples)
- Raters: DeepSeek, GLM, Qwen (cross-alias); controls by DeepSeek, GLM
- Pass cutoff: total >= 15; reliability floor: kappa >= 0.6 or ICC(2,1) >= 0.7

## Sample

- Selected specified intents: 10 (quotas easy 2 / medium 4 / hard 4); workflow ceiling 90
- Selected cells: 90; ratable: 32; no_workflow: 58; blinding_violation: 0
- Scored workflow x rater records: 56; missing: 8

## Reliability

- Complete workflows (both raters): 25
- Cohen's kappa: 0.3363 (95% CI [-0.10619469026548672, 1.0])
- ICC(2,1): 0.8059 (95% CI [0.5546626361032758, 0.9207702010796498])
- Floor met: yes

## Controls

- Validity check: `failed`
- Failure reasons: correct_controls_scored_too_low

| control | role | criterion 1 mean | total mean |
|---|---|---|---|
| rnaseq_bowtie2.oxoflow | negative_control | 1.0000 | 12.0000 |
| shell_only_skeleton.oxoflow | negative_control | 1.0000 | 5.0000 |
| wgbs_bismark_correct.oxoflow | positive_control | 4.5000 | 15.5000 |
| wgbs_bwa_bismark.oxoflow | negative_control | 1.0000 | 10.0000 |
| wgbs_bwameth_methyldackel.oxoflow | over_constraint_control | 2.5000 | 12.5000 |

- Negative controls: criterion-1 mean 1.0000 (<= 2); total mean 9.0000 (<= 12)
- Correct controls: criterion-1 mean 3.5000 (>= 4); total mean 14.0000 (>= 18)

## Arm comparison

- Not reported: control_separation_failed

## Limitations

- Raters share the generators' free CSU service/family; the rubric is EXPLORATORY and NOT independent and cannot exclude shared-family bias.
- The rubric scores the workflow text, not execution; the deterministic layer (d) remains the campaign's primary outcome.
- The sample is small (10 specified intents x 3 arms x campaign seed 1, up to three generator aliases per cell; at most 90 workflows) and every arm comparison is exploratory.
- Below the pre-registered reliability floor, or when the control separation check fails, no arm comparison is reported and the rubric is descriptive only.
- A selected cell with no generated workflow is recorded as no_workflow and is never scored 0; 0 is reserved for 'not a workflow'.
- Disagreement between the two raters is reported as-is; no adjudicated score is fabricated and no human expert spot-check was available.
