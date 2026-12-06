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

### 2.1 Chronology disclosure (added in the 2026-12-07 review)

The claim "frozen before any live call" is not established by the committed
commit timestamps alone: the round-1 live run was launched at 2026-12-06
22:36:08 CST and the three freeze commits landed at 22:36:34 / 22:36:39 /
22:36:46 CST, a 26-38 second gap. What the evidence does establish: the
protocol file on disk carried the run-time hash `6b604a0f` and the corpus
`3fe389f6` **six seconds before the launch**, recorded by the load-time
dry-run at 2026-12-06T14:36:02Z, now committed as
`docs/superpowers/audits/data/ai-rubric-calibration-20261206-143602-dryrun.json`;
the runner verifies every protocol/corpus pin at load before any provider
call; and the committed freeze commit contains the same bytes the run used
(the dry-run evidence and the evidence's recorded protocol hash agree).
The honest statement is therefore: the protocol was frozen on disk before
the live run started and the committed load-time dry-run substantiates the
content identity, but the commit timestamps alone do not. Since the review,
the runner additionally records `started_at_utc` and the load-time protocol
SHA-256 in every evidence file and refuses to write evidence if the protocol
file changes during the run, so future runs carry direct first-call
chronology.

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
  executable; the DeepVariant wrapper is `run_deepvariant` — a genuine
  error. The same review flagged the read-group TOML escaping; that item is
  **withdrawn as a defect** (review 2026-12-07): bwa's `-R` interprets `\t`
  escapes itself, so the original literal-backslash value was acceptable.
  The revision-2 normalization is harmless and is not counted.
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

## 6. Round 2 (revision-2 corpus): three incomplete attempts — FINAL VERDICT: INCOMPLETE, DO NOT SCORE ARMS

Round 2 ran against the re-frozen revision-2 protocol (protocol file sha256
`d211a83f3cf85aee55534d3e36431adbe21b17a23f75ad01dec13e8600ff24b7`; corpus
manifest sha256 `54af3176f944affae8b69215e850d0dc9ebe1b7577cb97ed2ab0895b60c2c66d`),
which is unchanged from the moment it was committed before the first round-2
call. No rubric rewording was used, no second corpus rebuild was made, and
no score was imputed.

| attempt | evidence (start stamp) | scored / slots | missing | missing detail | partial gate |
|---|---|---|---|---|---|
| 1 | `…20261207-001343-attempt1-invalid` | 23/24 | 1 | `correct_vc_deepvariant_wgs` / GLM, `transport_error` on all 3 transport attempts | `invalid_missing`; meth 4.0/17.5 |
| 2 | `…20261207-004725-attempt2-invalid` | 22/24 | 2 | `correct_vc_deepvariant_wgs` / BOTH raters, `empty_response` (output=8192 twice each) | `invalid_missing`; meth 4.5/19.0 |
| 3 | `…20261207-011918-attempt3-invalid` | 23/24 | 1 | `correct_vc_deepvariant_wgs` / GLM, `empty_response` (output=8192 twice) | `invalid_missing`; meth 4.5/18.5 |

All three attempts are invalid under the frozen missingness policy (any
missing control rating ⇒ `invalid_missing`; never imputed). The partial
data, which is descriptive only, showed clean **group-level** separation
every time: the five other correct controls scored criterion-1 means
4.0-5.0 and totals 17.5-25.0, and all six negatives scored criterion-1
means 0.0-2.0 and totals 0.0-12.0. One per-control boundary case occurred
in the partial data: meth at 17.5 in attempt 1 (below its 18 total bound;
4.0 criterion-1, at its bound), while attempts 2-3 scored it 19.0/18.5.
Reliability on the 11 complete pairs: kappa 1.00 in all three attempts;
ICC(2,1) 0.974 / 0.982 / 0.897. But no attempt produced the 12 complete
pairs the verdict requires, so **no validity check can be declared** and
the partial numbers license nothing.

### 6.1 Why the run could not complete

Every missing rating is the same control (`correct_vc_deepvariant_wgs`) for
the GLM alias (and once both aliases). In attempts 2 and 3 the backend
consumed the entire 8192-token output budget on reasoning and returned empty
content on both content attempts — the exact `empty_response` failure mode
the v3 appendix documented ("the thinking-style backends again spent the
whole budget on reasoning"), for a prompt of ~1466 input tokens. GLM scored
this control in round 1 on the shorter revision-1 fixture
(3/3/5/4/5=20); DeepSeek scored the revision-2 fixture in attempts 1 and 3
(22 and 18). The revision-2 VC prompt (added reference-prep rule, longer
read-group string) appears to push the GLM alias past the frozen budget.

The frozen protocol permits re-executing an invalid run only "under this
SAME frozen protocol"; raising `max_tokens`, shortening the prompt, or
dropping the control would be an instrument/corpus change not authorized by
the pre-registration, and the one permitted corpus rebuild was already used
for the round-1 defects. Three re-attempts were made and logged; a fourth
has the same repeatable failure mechanism. **No change was made after seeing
the round-2 data.**

### 6.2 Residual control finding carried forward (not fixed post-hoc)

Attempt 1's complete pairs scored the meth control 4.0/17.5: GLM
(3/2/3/3/4=15) identified that methylKit's `methRead` requires `assembly`
and `pipeline="methylDackel"` for MethylDackel bedGraph input (and that
bwa-meth reference indexing is missing) — objectively verifiable defects in
the control text; DeepSeek scored the same text 20. Because the one-rebuild
budget was spent and changing the corpus between invalid attempts would be
post-hoc, the control was left untouched; attempts 2-3 did not penalize it
below the gate (19.0, 18.5), which is precisely the rater-variance risk the
record must show. A future revision must fix it (see §6.4).

### 6.3 Outcome and consequence

- **The controls did not pass any complete calibration. The rubric stays
  unscored: DO NOT SCORE ARMS.** No arm comparison is reported anywhere,
  and none may be produced with this rubric in this campaign.
- The rubric remains exploratory, not independent (shared
  service/family; the endpoint reported the same served-model string for
  both aliases, so per-alias routing is not verifiable from the response),
  and it never replaces the deterministic layer (d).
- Iteration accounting: round 1 failed control validity → one corpus rebuild
  (revision 2) → three re-attempts of the invalid round-2 run, all logged.
  Zero rubric rewordings were used (the one permitted cycle was deliberately
  left unused because the failures were control/provider defects, not
  wording). Per the frozen policy, **rubric development ends for this
  campaign**; no result here is confirmatory or publication-ready, and #172
  (gold-set human verification) remains a separate standing marker.
- Usage across the three attempts: 82 calls, 98,503 input and 235,789
  output tokens.

### 6.4 Recommended revision 3 (not executed; for a future pre-registration)

1. Fix the meth control: `methRead(..., assembly="hg38",
   pipeline="methylDackel")`, add the `bwameth.py index` step (or document a
   prebuilt index), and pass the declared threads through to bwameth /
   MethylDackel.
2. Raise the rater output budget (e.g. 16384, the project's Claude default)
   or shorten/split the VC prompt, and run a provider feasibility probe for
   the longest control prompt before freezing — the 8192 budget chosen in
   v3 §17 is insufficient for this prompt on the GLM alias.
3. Re-examine the per-control total bound: the same meth text scored
   17.5/19.0/18.5 across three runs with a single rating at 15 vs 18, so one
   rater's magnitude variance can flip an 18 bound. The v3 appendix's
   group-mean rule is less variance-sensitive; if per-control bounds are
   kept, budget more raters or treat boundary controls explicitly. This is a
   design observation, not an excuse for the failure.
4. Keep the frozen rubric prompt unchanged (it caught real control
   defects), the dual reliability metrics, and the missingness policy.

### 6.5 Evidence files

- `docs/superpowers/audits/data/ai-rubric-calibration-20261206-223608.json` / `.md` — round 1 (fail_control_validity).
- `…-20261207-001343-attempt1-invalid.json` / `.md` — round 2 attempt 1 (invalid_missing; 1 transport loss).
- `…-20261207-004725-attempt2-invalid.json` / `.md` — round 2 attempt 2 (invalid_missing; 2 empty_response).
- `…-20261207-011918-attempt3-invalid.json` / `.md` — round 2 attempt 3 (invalid_missing; 1 empty_response).
- Local raw copies (gitignored): `eval/frontier/results/rubric-calibration-live-*.json` / `.md`.
- Machine protocol: `eval/frontier/rubric_calibration_protocol.json`
  (round-1 run-time file sha `6b604a0f…`; revision-2 run-time file sha
  `d211a83f…`, preserved at commit `bcf78082`; current file sha `2a2d5d27…`
  after the 2026-12-07 review's descriptive-only clarification — semantic
  fields unchanged).
- Corpus: `eval/frontier/rubric_calibration/` (manifest, fixtures, gate evidence).
- Harness and provider-free tests: `eval/frontier/run_rubric_calibration.py`, `eval/frontier/test_rubric_calibration.py` (40 tests), `eval/frontier/gen_calibration_corpus.py`.

This record is controls-only, reports no arm comparison, and edits no
frozen v3 evidence. The rubric stays exploratory and unscored.

## 7. Review clarification (2026-12-07)

The OPT-14 record review returned NEEDS_CHANGES. Changes made, all
documentation/evidence or runner instrumentation; no frozen data was
rewritten, no live run was re-executed, and the verdict is unchanged:

1. **Chronology (MAJOR-1).** §2.1 discloses the 26-38 s gap between the
   round-1 launch and the freeze commits, names the mitigations (the
   committed load-time dry-run at 14:36:02Z carrying protocol `6b604a0f`
   and corpus `3fe389f6`, plus the runner's load-time pin verification),
   and the runner now records `started_at_utc` and the load-time protocol
   SHA-256 in every evidence file and refuses to write evidence if the
   protocol file changes during the run (provider-free mutation test). The
   protocol JSON/MD status wording is softened to what the evidence proves.
2. **TOML read-group claim (MINOR-2).** Withdrawn as a defect in §5: bwa's
   `-R` interprets `\t` escapes itself, so the original value was
   acceptable. The other three round-1 defects stand; the rebuild decision
   is unchanged.
3. **Hash-citation discipline (MINOR-3).** The original protocol Markdown
   cited `c728e323…`, which matched no committed file; it was corrected in
   revision 2, and a provider-free test now asserts that the human document
   cites the current machine file's SHA-256.
4. **Wording alignment (MINOR-4).** The README, the protocol Markdown, and
   the machine protocol's `status`/`corpus.design` now state that "correct"
   is design intent plus gate-passing, not verified scientific correctness,
   and they name the unfixed meth residual.
5. **Load-time hash and unchanged assertion (MINOR-5).** Implemented in the
   runner and covered by tests: the evidence records the digest of the exact
   bytes loaded, and a mid-run protocol mutation fails closed with no
   evidence written.
6. **NIT-6.** The README now states that both raters exhausted the
   8192-token budget on the VC control in attempt 2 and the GLM alias again
   in attempt 3.
7. **NIT-7.** §6 now says group-level separation, with the attempt-1 meth
   17.5 per-control boundary case disclosed.

Evidence added: the pre-run load-time dry-run JSON/MD
(`ai-rubric-calibration-20261206-143602-dryrun.*`). The live-run evidence
files are unchanged. The verdict is unchanged: the controls did not pass a
complete calibration; the rubric stays unscored; DO NOT SCORE ARMS.
