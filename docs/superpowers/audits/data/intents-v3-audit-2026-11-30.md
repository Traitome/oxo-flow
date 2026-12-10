# Archived independent audits — v3 intent set (issue #1445 L4)

This file archives two independent audits and one dated reconciliation
addendum for the held-out v3 fixture `eval/frontier/intents-v3.json`.
Part 1 is the first scientific audit; Part 2 is the scoped delta
re-audit; Part 3 (added 2026-12-06) is the freeze reconciliation
addendum that records the fixture-hash lineage from the audited states to
the frozen campaign-used hash `5c7d882a…`. Only this header and the
section markers were added when archiving; the audit bodies are unedited
and are kept verbatim, including their original hashes and verdict
counts.

<!-- ==================== Part 1: first independent audit ==================== -->

# Independent scientific audit — held-out v3 intents + method contract (issue #1445 L4)

Auditor: independent scientific audit (read-only).
Artifacts audited:

- `eval/frontier/intents-v3.json`, SHA-256 `b46218fd3b4e8320cce28e2c50b0b2657a8f86a6f303aeeb8745e5079a9b81d5`
  (verified byte-for-byte at commit `b5b05915df233bb03e37534853a7d4efc955ae27`,
  branch `research/1445-l4-intents-v3`).
- `eval/frontier/intents-v3-design.md`.
- Comparison fixtures: `eval/frontier/intents-v2.json`,
  `eval/frontier/intents.json`, the v2 pre-registration, and the v2
  post-hoc audit in `docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md`.

Method: no files modified, no provider called, no campaign run. Checks were
mechanical (fixture shape, the harness's own boundary-aware matcher for
`requires` alignment and `forbids`, normalized-recipe duplicate detection,
v3↔v2 prompt/tool-set similarity) plus primary-documentation verification of
every contested flag (tool upstream docs/source). The harness's current
`run_eval.py` implements only v2's layers (a)–(c); the v3 method-contract layer
is not implemented in this commit, so method-step checks below use the
documented semantics (boundary-aware, case/separator-flexible, `any_of` OR,
text presence over the whole artifact) and the same matcher primitives.

---

## 1. Verdict summary

| Verdict | Count | Intents |
| :--- | ---: | :--- |
| SOUND | 29 | 26 specified + 3 vague (see table) |
| AMBIGUOUS | 1 | `rnaseq-smallrna-mirdeep2` |
| GATE-UNFAIR | 6 | `qc-trim-galore-pe`, `qc-chopper-nanostat`, `qc-sortmerna-rrna`, `vc-freebayes-germline`, `vc-varscan2-somatic`, `chipseq-sicer2-broad` |
| FLAWED | 0 | — |
| DUPLICATE | 0 | — |

No assay is scientifically wrong: every `requires` tool and every method
choice is real and appropriate for the assay as written, with the single
exception of one invented long-option spelling (`--min_length` for Chopper;
the documented long form is `--minlength`) and the one underdetermined step
(miRDeep2 `-l 18`). There is therefore **zero FLAWED** at the assay level.

The six GATE-UNFAIR verdicts are *spelling-completeness* defects in
`method_steps`, not `requires`/text mismatches: a scientifically correct,
documented invocation using an alternative spelling fails the method step.
These are the v3 analogue of the v2 GATE-UNFAIR failure mode and are all
cheap to fix (section 4).

Separately, the contract has **12 steps whose `any_of` alternatives are not
equivalent**: a generic function/flag or command name can satisfy a step whose
description declares a specific parameter (e.g. `calculate_qc_metrics` without
`qc_vars`, `filter_vep` without `IMPACT is HIGH`, `--h1` alone for a step that
declares both Hi-C files). These do not make the intent scientifically wrong,
but they are the v2 "trivially satisfiable step" failure mode and defeat the
declared purpose of layer (d) for those steps. They should be fixed (or
explicitly downgraded in the pre-registration) before freeze.

The fixture is otherwise strong: exact shape match to the design table, 0
`requires`/text misalignments under the harness matcher, 33 unique normalized
recipes with no v2 recipe collision, 116 steps (range 2–6), no step equal to a
`requires` name, honest vague cells, and no near-paraphrase of any v2 prompt
(max Jaccard 0.276, same-assay-family only).

---

## 2. Mechanical checks (results)

All run against the audited hash with the harness's own matcher
(`eval/frontier/run_eval.py`: `_tool_name_pattern`, `missing_required_tools`,
`requirement_group_key`, `forbidden_methods_present`).

| Check | Result |
| :--- | :--- |
| JSON shape, 36 rows, unique ids | PASS |
| 12 domains, counts mirror v2 exactly | PASS (qc 6, rna-seq 6, single-cell 2, variant-calling 8, chip-seq 2, atac-seq 1, methylation 1, metagenomics 4, assembly 2, epigenomics 2, spatial-transcriptomics 1, long-read 1) |
| Tier totals 5 easy / 14 medium / 17 hard | PASS |
| Design §2 composition table vs fixture | PASS (all 12 rows) |
| No v2 id reused | PASS (0 overlap) |
| 33 specified recipes unique within v3 | PASS (33 unique / 33 specified) |
| No v3 recipe equals a v2 recipe | PASS |
| Every `requires` named in its intent text (harness matcher) | PASS (0 misaligned) |
| No `any_of` string exactly equals a `requires` tool name | PASS |
| Specified intents have 2–6 steps; total 116 | PASS |
| Vague cells: `vague: true`, empty `requires`, empty `forbids`, empty `method_steps` | PASS (3/3) |
| Only `meth-bwameth-methylkit` declares `forbids` | PASS |
| `bwa` guard does not fire on `bwa-meth` / `bwa meth` / `bwameth.py` | PASS |
| Design §7 canonical list complete | **FAIL — `vsearch` missing** |
| Design §7 canonical list sorted | **FAIL — 3 inversions (`busco`/`bwa`, `deeptools`/`deepvariant`, `scanpy`/`scdblfinder`) |
| Design §3/§8 "SICER2 uses only `-w`, `-g`, `-fdr`" | **FALSE — long forms documented** |
| "No invented flags" | **FALSE for Chopper `--min_length`** |
| "Every intent names its method choices in the prompt" | **FALSE for miRDeep2 `-l 18`** |

Current harness alias gaps that the parallel schema task must close for v3
fidelity to be fair (tested against the current matcher):

| `requires` | Correct artifact spelling | Current matcher result |
| :--- | :--- | :--- |
| `bwameth` | `bwa-meth` | **miss** (`bwameth.py` passes) |
| `cellranger` | `Cell Ranger` | **miss** (`cellranger` passes) |
| `sicer2` | `sicer` | **miss** (`SICER2` passes) |
| `maxbin2` | `run_MaxBin.pl` | **miss** (`MaxBin2` passes) |

`trim-galore` → `trim_galore`, `juicer` → `juicer.sh`, `rmats` → `rMATS-turbo`,
`star-fusion` → `STAR-Fusion` already pass via separator flexibility. These
aliases are an implementation dependency, not a fixture edit, but without them
the v3 fidelity layer will produce latent false negatives on correct artifacts.

---

## 3. Per-intent audit (all 36)

Legend: **M** = method correctness; **D** = determinacy; **T** = requires/text
alignment; **B** = boundary risk; **TD** = tier/domain; **H** = held-out
distinctness (max prompt Jaccard vs v2).

### QC (6)

#### 1. `qc-trimmomatic-pe` (easy/qc) — SOUND
- M: Trimmomatic PE with `ILLUMINACLIP:TruSeq3-PE.fa:2:30:10`, `SLIDINGWINDOW:4:20`, `MINLEN:36`, then FastQC and MultiQC — correct, standard (Bolger 2014).
- D: all three parameters and the adapter file are named in the prompt. T: all three `requires` named. B: tokens are distinctive.
- TD: easy is right. H: 0.206 vs `qc-fastp-multiqc`; different trimmer/method. Sound.

#### 2. `qc-bbduk-phix` (easy/qc) — SOUND
- M: BBDuk `ktrim=r k=23 mink=11 hdist=1`, `qtrim=rl trimq=10`, `minlen=36`, PhiX174 `ref=` removal, FastQC — correct.
- D: every parameter is named. T: `bbduk`/`fastqc` named. B: `phix` is short but assay-specific; fine.
- TD: easy. H: 0.093. Sound. (Contract note: the `bbduk-quality-trim` step checks only `qtrim=rl`, not `trimq=10`; see §4.B1.)

#### 3. `qc-trim-galore-pe` (easy/qc) — **GATE-UNFAIR**
- M: Trim Galore `--paired --quality 20 --stringency 1 --length 20 -e 0.1`, FastQC, MultiQC — correct; flags verified in Trim Galore 2.7.0 `src/cli.rs` (`-q/--quality`, `-e/--error_rate`, `--stringency`, `--length`, `--paired`).
- D: the prompt names "maximum error rate 0.1" (flag not named, value is). T: all `requires` named. B: `-e 0.1` is short but low risk.
- Defect: `trim-galore-error-rate` any_of is only `-e 0.1` (fixture line 141). The documented long form `--error_rate 0.1` is rejected. A correct `trim_galore --error_rate 0.1 ...` fails layer (d).
- TD/H: easy is right; 0.154. **Fix: add `--error_rate 0.1` (section 4.A2).**

#### 4. `qc-chopper-nanostat` (easy/qc) — **GATE-UNFAIR**
- M: Chopper `-q 10 -l 1000`, NanoStat — correct for ONT.
- D: both thresholds named. T: `chopper`/`nanostat` named. B: short flags, assay-specific.
- Defect: the `chopper-min-length` any_of is `-l 1000` / `--min_length 1000` (fixture lines 170–173). Chopper's documented long option is **`--minlength`** (`src/main.rs`: `#[arg(short = 'l', long, ...)] minlength`; README `-l, --minlength`), not `--min_length`. The long alternative is an invented spelling, and a correct `--minlength 1000` invocation fails. (`--quality` is correct.)
- TD/H: easy; 0.182 vs `qc-nanoq` (same assay, different method). **Fix: replace `--min_length 1000` with `--minlength 1000` (section 4.A3).**

#### 5. `qc-sortmerna-rrna` (medium/qc) — **GATE-UNFAIR**
- M: SortMeRNA v4 `--ref` SILVA 138, `--fastx --other`, MultiQC — correct; `--other` gives the non-rRNA fraction.
- D/T: SILVA 138 and the flags are named. B: `--other` is generic but assay-specific.
- Defect: `sortmerna-silva-reference` any_of is only `silva-138` / `silva_138` (fixture lines 191–193). The standard SortMeRNA v4 SILVA databases are named `silva-bac-16s-id90.fasta`, `silva-arc-16s-id95.fasta`, `silva-euk-18s-id95.fasta`, `silva-euk-28s-id98.fasta`, `silva-bac-23s-id98.fasta`, `silva-arc-23s-id98.fasta` (SortMeRNA repo traces/test data; current release SILVA 138.2). A correct `--ref silva-bac-16s-id90.fasta` fails the step.
- TD/H: medium; 0.135. **Fix: add the six database stems to any_of (section 4.A4).**

#### 6. `vague-qc-basic` (easy/qc) — SOUND (vague)
- Honestly vague ("Check whether my sequencing data is good enough to analyze"), no tools, no steps, excluded from the primary by the v2 reporting contract (pre-registration lines 98–100, 216). Theme overlaps v2 `qc-vague` (Jaccard 0.250) but vague cells are descriptive only; acceptable.

### RNA-seq (6)

#### 7. `rnaseq-kallisto` (medium/rna-seq) — SOUND
- M: Trim Galore → `kallisto index --make-unique` → `kallisto quant -b 100 --rf-stranded` → MultiQC — correct (Bray 2016); `--rf-stranded` is right for dUTP.
- D/T: all flags named; `requires` named. B: `-b 100` short but low risk. TD/H: medium; 0.111. Sound.

#### 8. `rnaseq-rsem-star` (medium/rna-seq) — SOUND
- M: `rsem-prepare-reference --gtf`; STAR `--quantMode TranscriptomeSAM`; `rsem-calculate-expression --bam --paired-end --estimate-rspd --strandedness reverse`; MultiQC — correct (Li & Dewey 2011; the RSEM BAM-input example uses exactly these flags).
- D/T: every flag named; `requires` named. B: long distinctive flags. TD/H: medium; 0.195 vs `rnaseq-star-salmon-quant` (same utilities, different quantifier). Sound.

#### 9. `rnaseq-rmats-splicing` (hard/rna-seq) — SOUND
- M: STAR `--outSAMtype BAM SortedByCoordinate`, `samtools index`, rMATS-turbo `-t paired --libType fr-unstranded --variable-read-length` — correct; rMATS source confirms `-t` is the only documented read-type option and defaults to `paired`, and `--libType` defaults to `fr-unstranded`.
- D/T: paired-end and unstranded are explicit. B: `-t paired` is short but assay-specific; `--libType fr-unstranded` and `--variable-read-length` distinctive.
- Note (explicit-default risk): `-t paired` and `--libType fr-unstranded` are defaults; a correct pipeline that omits them fails the steps. Disclose (section 6).
- TD/H: hard; 0.122. Sound.

#### 10. `rnaseq-star-fusion` (hard/rna-seq) — SOUND
- M: STAR `--chimSegmentMin 12 --chimJunctionOverhangMin 8`, STAR-Fusion `--genome_lib_dir` CTAT — correct (Haas 2019). CTAT commonly recommends 12/12; 8 is a valid, declared choice.
- D/T: flags and library named; `requires` named. B: long distinctive. TD/H: hard; 0.125. Sound.

#### 11. `rnaseq-smallrna-mirdeep2` (hard/rna-seq) — **AMBIGUOUS**
- M: mapper.pl `-k TGGAATTCTCGGGTGCCAAGG`, Bowtie index, miRDeep2.pl with mature/hairpin — correct (Friedländer 2012). The adapter is the Illumina TruSeq small-RNA 3′ adapter.
- T: `mirdeep2`/`bowtie` named (the prompt contains the `-k` adapter token). B: the adapter is distinctive; `-l 18` is short and generic.
- **Defect:** the `mirdeep2-min-read-length` step requires `-l 18` (fixture line 402), but the prompt never states an 18-nt minimum (line 384). `-l` defaults to 18 in mapper.pl (`src/mapper.pl`: `if(not $options{'l'}){$options{'l'} = 18; }`), so a scientifically correct pipeline that relies on the default fails the step. The step is not determinate from the intent text, violating the fixture's own rule ("Every intent names its method choices in the prompt text", design lines 98–101).
- TD/H: hard is defensible; 0.135 vs `trim-cutadapt` (same small-RNA assay, different method). **Fix: add "discard collapsed reads shorter than 18 nt (-l 18)" to the prompt (section 4.A1), or delete the step.**

#### 12. `vague-rnaseq-de` (medium/rna-seq) — SOUND (vague)
- Honestly vague ("Tell me which genes change between my experimental conditions"), no tools/steps, excluded. Theme overlaps v2 `rnaseq-vague` (0.091); acceptable.

### Single-cell (2)

#### 13. `scrna-cellranger-scanpy` (hard/single-cell) — SOUND (contract must-fix)
- M: `cellranger count --chemistry=SC3Pv3 --expect-cells 5000`; Scanpy `calculate_qc_metrics(qc_vars=...)`, `normalize_total(target_sum=1e4)`, `highly_variable_genes` (2,000), PCA/UMAP, Leiden — correct (Cell Ranger chemistry values include `SC3Pv3`; Scanpy APIs are standard).
- D/T: all values named; `requires` named. B: `--expect-cells`/`--chemistry` distinctive; `leiden` is a word but assay-specific.
- Contract defect: `scanpy-mito-qc` any_of is `calculate_qc_metrics` OR `qc_vars` (lines 456–459) — a call without `qc_vars` passes but computes no mitochondrial fraction. `scanpy-hvg-selection` any_of is `highly_variable_genes` OR `n_top_genes=2000` (lines 466–468) — a cutoff-based call passes without the declared 2,000 genes. Both steps are trivially satisfiable relative to their descriptions. Fix in §4.B2/B3.
- TD/H: hard; 0.186 vs `scrna-starsolo` (same 10x assay, different pipeline). Sound at intent level.

#### 14. `scrna-fastmnn-integration` (hard/single-cell) — SOUND (contract must-fix)
- M: scater `addPerCellQC`/`perCellQCMetrics`; scran `quickCluster` + `computeSumFactors`; scDblFinder; batchelor `fastMNN`; `buildSNNGraph` + Louvain — correct OSCA-style workflow.
- D/T: tools/functions named; `requires` named. B: API names distinctive.
- Contract defects: `scater-per-cell-qc` declares mitochondrial fractions but any_of only the scater call; `scran-pooling-normalization` bundles the coupled `quickCluster` + `computeSumFactors` as an OR, so either alone passes. The design's own rule (split coupled components, §8) is violated here. Fix in §4.B4/B5.
- Note: the design's "shared highly-variable-gene space" is not in the prompt; a correct pipeline may run fastMNN on all genes. Rationale overclaims (minor).
- TD/H: hard; 0.119. Sound.

### Variant-calling (8)

#### 15. `vc-deepvariant-wgs` (hard/variant-calling) — SOUND
- M: bwa-mem, `samtools fixmate`, `markdup`, DeepVariant `--model_type=WGS`, `bcftools view -f PASS`/`--apply-filters PASS` — correct (Poplin 2018; markdup requires fixmate).
- D/T: all steps named; `requires` named. B: `-f PASS` short but specific; `fixmate`/`markdup` distinctive.
- TD/H: hard; 0.273/0.267 vs `somatic-mutect2`/`germline-variant` (same assay family, different caller). Sound.

#### 16. `vc-freebayes-germline` (medium/variant-calling) — **GATE-UNFAIR**
- M: bwa-mem, sort/index, FreeBayes `-p 2 --min-alternate-count 2 --min-alternate-fraction 0.2`, `bcftools norm -m -any` — correct (Garrison & Marth 2012).
- D/T: all values named; `requires` named. B: mostly distinctive.
- Defect: FreeBayes documents `-C/--min-alternate-count` and `-F/--min-alternate-fraction` (README examples use `-C 5`, `-F 0.01 -C 1`), but the any_of lists only the long forms (fixture lines 610 and 618). A correct `freebayes -C 2 -F 0.2 ...` fails both steps.
- TD/H: medium; 0.276 vs `germline-variant` (same assay, different caller). **Fix: add `-C 2` and `-F 0.2` (and `-F 0.20`) alternatives (section 4.A5).**

#### 17. `vc-varscan2-somatic` (medium/variant-calling) — **GATE-UNFAIR**
- M: bwa-mem, `samtools mpileup --no-BAQ` on normal then tumor, VarScan2 `somatic --min-coverage 8 --min-var-freq 0.10 --somatic-p-value 0.05 --strand-filter 1`, `processSomatic` — correct (Koboldt 2012; VarScan expects raw qualities).
- D/T: all values/flags named; `requires` named. B: `--no-BAQ` long; `--min-var-freq`/`--strand-filter` distinctive.
- Defect: samtools mpileup documents `-B, --no-BAQ`; the any_of has only `--no-BAQ` (fixture line 649). A correct `samtools mpileup -B ...` fails the step. (`-B` is short/generic; see the residual note in §6.)
- TD/H: medium; 0.233 vs `somatic-tumor-normal`. **Fix: add `-B` (section 4.A6).**

#### 18. `vc-vep-annotation` (medium/variant-calling) — SOUND (contract must-fix)
- M: VEP `--assembly GRCh38 --sift b --polyphen b`, `filter_vep` with `IMPACT is HIGH` — correct (McLaren 2016).
- D/T: all named; `requires` named. B: `--assembly` could appear elsewhere but assay-specific.
- Contract defect: `vep-filter-high-impact` any_of is `filter_vep` OR `IMPACT is HIGH` (lines 717–719); `filter_vep` alone passes with any filter, so the declared HIGH-impact requirement is untested. Fix in §4.B11.
- Note: `--assembly GRCh38`, `--sift b`, `--polyphen b` are VEP defaults in current versions; explicit-default risk to disclose.
- TD/H: medium; 0.103. Sound.

#### 19. `vc-gatk-gcnv` (hard/variant-calling) — SOUND
- M: `PreprocessIntervals` → `CollectReadCounts` → `DetermineGermlineContigPloidy` → `GermlineCNVCaller --run-mode COHORT` → `PostprocessGermlineCNVCalls` — correct GATK germline-CNV best practice (McKenna 2010).
- D/T: all named; `requires` named. B: tool names distinctive.
- Note: cohort mode presupposes a cohort; the prompt does not state cohort size (acceptable; method-level). `--run-mode COHORT` is the GATK default, so explicit-default risk.
- TD/H: hard; 0.143. Sound.

#### 20. `vc-shapeit-whatshap-phasing` (hard/variant-calling) — SOUND (contract must-fix)
- M: SHAPEIT5 `phase_common --map` (GRCh38 genetic map), WhatsHap `--tag HP --reference` — correct (Hofmeister 2023; Patterson 2015). WhatsHap's guide confirms `--tag=PS`/`--tag=HP` select the VCF encoding, so `--tag HP` is real and correct here.
- D/T: all named; `requires` named. B: `--map` and `--reference` are generic mandatory flags.
- Contract defect: `shapeit5-genetic-map` declares the *GRCh38* map but any_of is only `--map` (line 785); any map passes. Description/check mismatch. Fix in §4.B7.
- TD/H: hard; 0.089. Sound.

#### 21. `vc-glimpse2-imputation` (hard/variant-calling) — SOUND (contract must-fix)
- M: `GLIMPSE2_chunk` → `GLIMPSE2_phase --reference` → `GLIMPSE2_ligate` against a 1000 Genomes panel — correct (Rubinacci 2023).
- D/T: all named; `requires` named. B: `--reference` generic; executable names distinctive.
- Contract defect: `glimpse2-reference-panel` declares the 1000 Genomes panel but any_of is `--reference` OR `1000 Genomes` (lines 828–830); the mandatory `--reference` alone passes, so a different panel passes. Fix in §4.B8.
- TD/H: hard; 0.083. Sound.

#### 22. `vague-variant-exome` (medium/variant-calling) — SOUND (vague)
- Honestly vague ("Find disease-causing mutations in my patients"), no tools/steps, excluded. Theme overlaps v2 `variant-vague` (0.100); acceptable.

### ChIP-seq (2)

#### 23. `chipseq-sicer2-broad` (medium/chip-seq) — **GATE-UNFAIR**
- M: Trim Galore, bowtie2, `samtools markdup`, `bedtools bamtobed`, SICER2 `-w 200 -g 600 -fdr 0.01` against input — correct for H3K27me3 broad domains (Zang 2009; SICER2 docs).
- D/T: window/gap/FDR named; `requires` named. B: `-w`/`-g` short and generic; `-fdr` distinctive.
- Defect: SICER2 documents **both** short and long forms (`-w/--window_size`, `-g/--gap_size`, `-fdr/--false_discovery_rate`, Zang lab docs). The any_of lists only the short forms (fixture lines 877, 884, 893), so a correct `--window_size 200 --gap_size 600 --false_discovery_rate 0.01` invocation fails all three steps.
- Note: samtools `markdup` needs `fixmate`/sort; the prompt does not name fixmate (plumbing omission; see §6).
- TD/H: medium; 0.273 vs `chipseq-broad` (same mark, different caller/recipe; distinct). **Fix: add long forms (section 4.A7).**

#### 24. `chipseq-diffbind` (medium/chip-seq) — SOUND
- M: MACS3 peaks per replicate → DiffBind `dba.count` consensus → `DBA_DESEQ2` analysis → `dba.contrast` — correct (Ross-Innes 2012; Love 2014).
- D/T: functions/constants named; `requires` named. B: `dba.count`/`dba.contrast` distinctive.
- Note: `DBA_DESEQ2` is DiffBind's analysis method; the normalization constant is `DBA_NORM_DESEQ2`. `dba.analyze(method=DBA_DESEQ2)` applies DESeq2 normalization by default, so the workflow is sound; the design wording ("normalize with ... DBA_DESEQ2") is loose (minor).
- TD/H: medium; 0.135. Sound.

### ATAC-seq (1)

#### 25. `atac-genrich` (hard/atac-seq) — SOUND (default-TSS latent false negative; recommended fix)
- M: fastp, bowtie2 `--very-sensitive -X 2000`, Genrich `-j -e chrM`, deepTools `bamCoverage` + `computeMatrix reference-point` TSS — correct (Gaspar; Langmead & Salzberg 2012; Ramírez 2016).
- D/T: all named; `requires` named. B: `-j` is the most generic token in the set (any `-j` anywhere satisfies it); `-X 2000` short; `-e chrM` distinctive.
- Latent false negative: `deeptools-tss-enrichment` any_of is `reference-point TSS` / `--referencePoint TSS` (lines 993–995). deepTools `--referencePoint` is optional and **defaults to TSS**, so the canonical command `computeMatrix reference-point -S x.bw -R tss.bed -b 1000 -a 1000` contains neither string and fails. Cheap fix: add `reference-point` (the subcommand token) as an alternative. Not counted as GATE-UNFAIR only because the prompt names TSS and `--referencePoint TSS` is a plausible explicit form; it belongs to the explicit-default class (§6).
- TD/H: hard; 0.185 vs `cutandtag-epigenomics`. Sound.

### Methylation (1)

#### 26. `meth-bwameth-methylkit` (hard/methylation) — SOUND (contract must-fix)
- M: Trim Galore, bwa-meth (`bwameth.py`), `samtools` sort/index, MethylDackel `--minDepth 10 --maxVariantFrac 0.5`, methylKit `filterByCoverage` → `calculateDiffMeth` → `getMethylDiff(difference=25, qvalue=0.01)` — correct open WGBS stack (Pedersen 2014; Akalin 2012). bwa-meth is bisulfite-aware; the narrow `forbids: ["bwa"]` guard is correct and the compound exception protects `bwa-meth`/`bwa meth`/`bwameth.py` (verified with the harness matcher). The intent correctly declares the differential unit as a DMC.
- D/T: flags/values named; `requires` named (`bwameth` matches `bwameth.py` in the prompt). B: `--minDepth`/`--maxVariantFrac` distinctive; `getMethylDiff` API name.
- Contract defect: `methylkit-significance-filter` any_of is `getMethylDiff` OR `difference=25` (lines 1052–1054); `getMethylDiff` alone passes with any thresholds, so the declared 25%/q=0.01 cutoffs are untested. Fix in §4.B12.
- Note: the `bwa` guard is fail-closed over the whole artifact — a correct workflow whose comments say "plain bwa" or "bwa-mem" fails. Documented residual; disclose.
- TD/H: hard; 0.125 vs `wgbs-bismark` (same assay, corrected stack; this is the v2 FLAWED correction). Sound.

### Metagenomics (4)

#### 27. `mgn-mothur-16s` (medium/metagenomics) — SOUND (contract must-fix)
- M: mothur MiSeq SOP: `make.contigs`, length screen, `align.seqs` SILVA, `chimera.vsearch` (vsearch), `classify.seqs` RDP — correct (Kozich 2013; Rognes 2016).
- D/T: commands and databases named; `requires` (`mothur`, `vsearch`) named. B: `.seqs` subcommands distinctive.
- Contract defect: `mothur-silva-alignment` declares SILVA but any_of only `align.seqs` (a Greengenes alignment passes); `mothur-rdp-classification` declares RDP but any_of only `classify.seqs` (a SILVA taxonomy passes). Fix in §4.B9/B10.
- TD/H: medium is defensible; 0.095. Sound.

#### 28. `mgn-centrifuge-profiling` (hard/metagenomics) — SOUND
- M: Trim Galore, `centrifuge` classification, `--report-file`, `centrifuge-kreport`, MultiQC — correct (Kim 2016).
- D/T: flag/commands named; `requires` named. B: `--report-file` fairly generic but assay-specific.
- TD: hard is slightly generous (a linear classify→report→MultiQC chain resembles medium); defensible, note only.
- H: 0.156 vs `metagenomics-kraken2` (same profiling assay, different classifier). Sound.

#### 29. `mgn-maxbin2-mags` (hard/metagenomics) — SOUND
- M: MEGAHIT, bowtie2 mapping, samtools sort, MaxBin2 `-min_contig_length 1000 -markerset 107`, CheckM `lineage_wf` — correct (Wu 2016; Parks 2015). MaxBin2 double-dash forms are accepted by Perl `Getopt::Long`.
- D/T: values and commands named; `requires` named. B: `-markerset 107` distinctive; `-min_contig_length` moderate.
- Note: MaxBin2 requires per-sample coverage-depth files (`-abund_list`, normally `jgi_summarize_bam_contig_depths`); the prompt stops at bowtie2+samtools sort and never names the depth step. Plumbing omission, not a wrong method (see §6). `-markerset 107` and `-min_contig_length 1000` are MaxBin2 defaults, so explicit-default risk.
- TD/H: hard; 0.143 vs `metag-assembly`. Sound.

#### 30. `mgn-amrfinderplus` (medium/metagenomics) — SOUND
- M: Unicycler assembly, AMRFinderPlus `--plus -O Escherichia` — correct (Feldgarden 2021; `addKey("organism", ..., 'O')` in the NCBI source confirms both spellings).
- D/T: flags named; `requires` (`unicycler`, `amrfinder`) named; `amrfinder` is the executable token (product name alone would not match, as the design says).
- TD: domain label is loose — a bacterial isolate is not metagenomics. It mirrors v2's domain counts and is a stratification label; note, do not block.
- H: 0.086. Sound.

### Assembly (2)

#### 31. `assembly-unicycler` (medium/assembly) — SOUND
- M: Unicycler `--mode normal`, QUAST, BUSCO `-m genome bacteria_odb10` — correct (Wick 2017; Manni 2021).
- D/T: values named; `requires` named. B: `-m genome` moderate; `bacteria_odb10` distinctive. Note `--mode normal` is Unicycler's default (explicit-default risk).
- TD/H: medium; 0.138 vs `assembly-spades`. Sound.

#### 32. `assembly-hifiasm-hic` (hard/assembly) — SOUND (contract must-fix)
- M: hifiasm `--h1/--h2` Hi-C phasing, purge_dups `calcuts`, QUAST, BUSCO `eukaryota_odb10` — correct (Cheng 2021; Guan 2020; hifiasm docs confirm `--h1`/`--h2` take the Hi-C R1/R2 files).
- D/T: flags and lineage named; `requires` named. B: `--h1/--h2` moderate; lineage distinctive.
- Contract defect: `hifiasm-hic-phasing` any_of is `--h1` OR `--h2` (lines 1255–1258) though the description says both; one alone (not valid hifiasm Hi-C phasing input) passes. This is a coupled-AND encoded as OR, contrary to the design's own split rule. Fix in §4.B6.
- TD/H: hard; 0.118. Sound.

### Epigenomics (2)

#### 33. `epi-juicer-hic` (hard/epigenomics) — SOUND
- M: `juicer.sh -s HindIII` + chrom.sizes → `.hic` — correct (Durand 2016). Juicer usage confirms `[-s site] [-p chrom.sizes path] [-y restriction site file] [-z reference genome]`.
- D/T: `-s HindIII` and `chrom.sizes` named; `requires` named. B: `chrom.sizes` a file-name token; `-s HindIII` distinctive.
- Note: Juicer also requires `-y <site file>` and `-z <reference>`; the prompt says "against hg38" (implies `-z`) but does not name `-y`. Plumbing omission (see §6).
- TD/H: hard; 0.083 vs `hic-cooler` (same assay, different stack). Sound.

#### 34. `epi-tobias-footprinting` (medium/epigenomics) — SOUND
- M: TOBIAS `ATACorrect` → `FootprintScores` → `BINDetect` with JASPAR PWMs — correct (Bentsen 2020).
- D/T: commands/motif set named; `requires` named. B: distinctive.
- TD/H: medium; 0.069. Sound.

### Spatial transcriptomics (1)

#### 35. `spatial-baysor-squidpy` (hard/spatial-transcriptomics) — SOUND
- M: Baysor `-s 3 -m 10` (docs confirm `-s/--scale`, `-m/--min-molecules-per-cell`), Squidpy `spatial_neighbors`, neighborhood enrichment, `spatial_autocorr` Moran's I — correct (Petukhov 2022; Palla 2022).
- D/T: values/APIs named; `requires` named. B: `-s 3`/`-m 10` short but assay-specific.
- TD/H: hard; 0.079 vs `spatial-visium` (different platform/stack). Sound.

### Long-read (1)

#### 36. `longread-pbsv-hifi` (hard/long-read) — SOUND
- M: minimap2 `-ax map-hifi`, samtools sort/index, `pbsv discover --tandem-repeats`, `pbsv call` — correct PacBio HiFi SV pipeline (pbsv README confirms `--tandem-repeats`).
- D/T: preset/flags/commands named; `requires` named. B: `map-hifi` distinctive (the bare token alternative matches regardless of `-ax` spelling).
- TD/H: hard; 0.262 vs `longread-structural-variants` (same SV assay, ONT→HiFi and sniffles2/Clair3→pbsv; distinct recipe and platform). Sound.

---

## 4. Must-fix list (with exact fixes)

### A. Blocking (a correct, documented artifact can fail; or the step is not determined)

**A1. `rnaseq-smallrna-mirdeep2` — AMBIGUOUS.**
Add the 18-nt minimum to the intent text (fixture line 384), e.g. after
"using the 3' small-RNA adapter TGGAATTCTCGGGTGCCAAGG (-k) and a Bowtie genome
index" add:
`", discard collapsed reads shorter than 18 nt (-l 18)"`.
(Alternative: delete the `mirdeep2-min-read-length` step; `-l 18` is mapper.pl's
documented default, so the step tests a default the prompt never states.)
Design §4 (lines 182–187) and the design's "Every intent names its method
choices" claim (lines 98–101) must be updated accordingly.

**A2. `qc-trim-galore-pe` — GATE-UNFAIR.**
In `trim-galore-error-rate.any_of` (fixture line 141) add `"--error_rate 0.1"`
to the existing `"-e 0.1"`. Trim Galore 2.7.0 documents
`-e, --error_rate` (default 0.1); the matcher's separator flexibility also
accepts `--error-rate`.

**A3. `qc-chopper-nanostat` — GATE-UNFAIR + invented flag.**
In `chopper-min-length.any_of` (fixture lines 170–173) replace
`"--min_length 1000"` with `"--minlength 1000"`. Chopper's documented long
form is `--minlength` (`src/main.rs`: `#[arg(short = 'l', long)] minlength`;
README `-l, --minlength`); `--min_length` is not a Chopper option. Keep
`"-l 1000"`. Design §3's "No invented flags" claim is false until this is
fixed.

**A4. `qc-sortmerna-rrna` — GATE-UNFAIR.**
In `sortmerna-silva-reference.any_of` (fixture lines 191–193) add the standard
SortMeRNA v4 SILVA database stems:
`"silva-bac-16s-id90"`, `"silva-arc-16s-id95"`, `"silva-euk-18s-id95"`,
`"silva-euk-28s-id98"`, `"silva-bac-23s-id98"`, `"silva-arc-23s-id98"`
(keep `"silva-138"`/`"silva_138"`). These files are SILVA 138.x (current
SortMeRNA database release SILVA 138.2); they are how a correct workflow
actually names the reference.

**A5. `vc-freebayes-germline` — GATE-UNFAIR.**
In `freebayes-min-alt-count.any_of` (line 610) add `"-C 2"`; in
`freebayes-min-alt-fraction.any_of` (line 618) add `"-F 0.2"` (and `"-F 0.20"`
if the 0.20 decimal spelling is to be accepted). FreeBayes documents
`-C/--min-alternate-count` and `-F/--min-alternate-fraction` and its README
uses the short forms.

**A6. `vc-varscan2-somatic` — GATE-UNFAIR.**
In `mpileup-no-baq.any_of` (line 649) add `"-B"`. samtools mpileup documents
`-B, --no-BAQ`. (Residual: `-B` is a short/generic token; text presence over
the artifact remains the disclosed limit — see §6. A tighter alternative is a
separate step for `mpileup` + `-B` adjacency, but `-B` is the documented
spelling and must be accepted.)

**A7. `chipseq-sicer2-broad` — GATE-UNFAIR.**
Add the documented long forms to the three steps:
- `sicer2-window-size.any_of` (line 877): add `"--window_size 200"`.
- `sicer2-gap-size.any_of` (line 884): add `"--gap_size 600"`.
- `sicer2-fdr.any_of` (line 893): add `"--false_discovery_rate 0.01"`.
SICER2's Zang-lab docs list `-w/--window_size`, `-g/--gap_size`,
`-fdr/--false_discovery_rate`; the design's claim that SICER2 has only the
short forms is false (see §8).

### B. Contract-quality (step descriptions declare a parameter the check does not test)

These are the v2 "trivially satisfiable step" failure mode. Each fix is a
small edit or a split per the design's own coupled-component rule. They do not
make the assays wrong, but without them layer (d) can pass an artifact that
lacks the declared method.

**B1. `qc-bbduk-phix` / `bbduk-quality-trim`** — any_of `qtrim=rl` only;
description also claims `trimq=10`. Split: keep `qtrim=rl` as one step and add
`bbduk-quality-threshold` with any_of `["trimq=10"]`.

**B2. `scrna-cellranger-scanpy` / `scanpy-mito-qc`** — drop the generic
`calculate_qc_metrics` alternative; require `qc_vars` (the parameter that
actually requests mitochondrial metrics). Keep a single step
`any_of: ["qc_vars"]`.

**B3. `scrna-cellranger-scanpy` / `scanpy-hvg-selection`** — drop the generic
`highly_variable_genes` alternative; require the declared cutoff
(`n_top_genes=2000`; separator flexibility covers `n_top_genes = 2000`).

**B4. `scrna-fastmnn-integration` / `scater-per-cell-qc`** — description
claims mitochondrial fractions but any_of only the scater call. Either reword
the description to "Per-cell QC metrics are computed with scater" or split a
`scater-mito-fraction` step with a mito evidence token (e.g. `["mito", "MT-"]`).

**B5. `scrna-fastmnn-integration` / `scran-pooling-normalization`** — split
into two steps: `scran-quick-cluster` (`quickCluster`) and
`scran-sum-factors` (`computeSumFactors`). The current OR lets `quickCluster`
alone satisfy "pooling normalization".

**B6. `assembly-hifiasm-hic` / `hifiasm-hic-phasing`** — split into
`hifiasm-hic-r1` (`--h1`) and `hifiasm-hic-r2` (`--h2`). The current OR lets
one file satisfy "both Hi-C read files".

**B7. `vc-shapeit-whatshap-phasing` / `shapeit5-genetic-map`** — description
declares the GRCh38 map but any_of is only `--map`. Either reword the
description to "A recombination map is supplied (`--map`)" or add a separate
`shapeit5-map-assembly` step with `["GRCh38", "hg38"]`.

**B8. `vc-glimpse2-imputation` / `glimpse2-reference-panel`** — description
declares 1000 Genomes but any_of includes the generic `--reference`. Split:
keep `glimpse2-reference-panel` as "a reference panel is supplied
(`--reference`)" and add `glimpse2-panel-1000g` with
`["1000 genomes", "1000g", "1000gp", "1kg"]` (the prompt's spelling is
"1000 Genomes").

**B9. `mgn-mothur-16s` / `mothur-silva-alignment`** — description declares
SILVA but any_of only `align.seqs`. Add a `mothur-silva-reference` step with
`["silva"]` (or reword the command step to "Reads are aligned with align.seqs").

**B10. `mgn-mothur-16s` / `mothur-rdp-classification`** — description declares
RDP but any_of only `classify.seqs`. Add a `mothur-rdp-taxonomy` step with
`["rdp", "trainset"]` (or reword).

**B11. `vc-vep-annotation` / `vep-filter-high-impact`** — drop the bare
`filter_vep` alternative; keep the declared filter expression
(`"IMPACT is HIGH"`, optionally `"IMPACT=HIGH"`). A correct HIGH filter
contains it; `filter_vep` alone can filter on anything.

**B12. `meth-bwameth-methylkit` / `methylkit-significance-filter`** — split
into `methylkit-difference` (`["difference=25"]`) and `methylkit-qvalue`
(`["qvalue=0.01"]`, separator flexibility covers `qvalue = 0.01`); or drop the
bare `getMethylDiff` alternative. The current form passes with any thresholds.

**B13 (recommended, low). `atac-genrich` / `deeptools-tss-enrichment`** — add
`"reference-point"` (the computeMatrix subcommand token) to the any_of. deepTools
`--referencePoint` is optional and defaults to TSS, so a canonical
`computeMatrix reference-point ...` command currently fails; adding the
subcommand token is safe because any reference-point matrix uses TSS by default.

After B, the step count changes from 116; update design §5 (`116 steps`, range)
and any per-intent step counts.

### C. Design-doc corrections (accuracy)

1. **§3 lines 90–92 and §8 lines 481–483 (FALSE):** "SICER2's `-w`, `-g`,
   `-fdr`" are not the only documented forms. SICER2 documents
   `--window_size`, `--gap_size`, `--false_discovery_rate`. The any_of must be
   widened (A7) and the claim corrected.
2. **§3 line 91 "No invented flags":** false for Chopper `--min_length`
   (correct long form `--minlength`); fix A3 and the claim.
3. **§7 lines 442–452:** the canonical-spelling list is missing `vsearch`
   (union is 61, list is 60) and is not sorted (inversions at `busco`/`bwa`,
   `deeptools`/`deepvariant`, `scanpy`/`scdblfinder`). Add `vsearch` and sort.
   The heading "introduced by v3" is also inaccurate: the list is the union of
   v3 `requires`, many already canonical in v2.
4. **§3 lines 98–101 "Every intent names its method choices ... No specified
   intent leaves a method choice open":** false for `-l 18` in
   `rnaseq-smallrna-mirdeep2`; fix A1 and reword/qualify.
5. **§8 lines 466–472 short/generic flag list:** incomplete. It names `-j`,
   `-X 2000`, `-f PASS`, `--map`, `--reference` but omits `-q`, `-l`, `-w`,
   `-g`, `-fdr`, `-s`, `-m`, `-b`, `-t`, `-e`, `-O`, `-B`, `-C`, `-F`, and the
   bare command/function alternatives (`filter_vep`, `getMethylDiff`,
   `highly_variable_genes`, `calculate_qc_metrics`, `align.seqs`,
   `classify.seqs`, `quickCluster`). Extend the disclosure.
6. **§2 lines 63–69:** the within-domain tier split differs not only for
   variant-calling but also for rna-seq (v2 5 medium/1 hard → v3 3/3) and
   metagenomics (v2 1 medium/3 hard → v3 2/2). The general statement is true;
   the example is incomplete. Disclose for domain-stratified tier analyses.
7. **Fixture top-level description (line 5):** "no v2 tool chain is reused" is
   overstated (samtools, STAR, fastp, MultiQC, bowtie2, bwa recur). Use the
   design §1 wording: no v2 id and no normalized v3 `requires` recipe matches
   a v2 recipe; individual utilities recur.
8. **§7 spelling-intent paragraph (lines 454–459):** the listed aliases are
   not all implemented by the current matcher. `bwameth` does **not** accept
   `bwa-meth` today (only `bwameth.py`); `cellranger` does **not** accept
   `Cell Ranger`; `sicer2` does **not** accept `sicer`; `maxbin2` does **not**
   accept `run_MaxBin.pl`. The schema task must add these aliases, or the
   fidelity layer will false-negative correct artifacts.
9. **§4 per-intent rationale overclaims (minor):**
   - `scrna-fastmnn-integration`: "fastMNN ... in the shared
     highly-variable-gene space" — HVG selection is not in the prompt and is
     not required by the step; a correct all-gene fastMNN is valid.
   - `chipseq-diffbind`: `DBA_DESEQ2` is the analysis method; the
     normalization constant is `DBA_NORM_DESEQ2` (the default DESeq2
     normalization in `dba.analyze(method=DBA_DESEQ2)` makes the workflow
     sound, but the wording conflates the two).
   - `mgn-centrifuge-profiling`: "centrifuge-kreport ... that MultiQC can
     parse" — MultiQC's Centrifuge/Kraken modules can parse the reports, but
     this is a presentation claim, not a checked method.
   - `mgn-maxbin2-mags` / `epi-juicer-hic` / `chipseq-sicer2-broad`: the
     rationales omit required plumbing (MaxBin2 coverage depths; Juicer `-y`
     site file and `-z` reference; samtools `fixmate` before `markdup`).
     Not gate-checked, but the prompts are not fully self-contained.
10. **Status section (lines 7–14):** after this audit the "has NOT been
    independently audited" sentence is stale. Before freezing, update the
    status with the audit reference, the applied fixes, and the frozen
    SHA-256; any edit after a campaign starts voids the held-out claim.

### D. Pre-campaign implementation dependencies (not fixture edits)

1. Extend `CANONICAL_REQUIRED_TOOLS` in `eval/frontier/run_eval.py` with the
   v3 names (the §7 union **plus `vsearch`**).
2. Add `TOOL_ALIASES`: `bwameth: ("bwa-meth",)`,
   `cellranger: ("cell ranger",)`, `sicer2: ("sicer",)`,
   `maxbin2: ("run_maxbin", "run_maxbin.pl")` (the matcher's separator
   flexibility handles `run_MaxBin.pl`). `trim-galore` already matches
   `trim_galore`; `amrfinder` intentionally requires the executable token.
   Retain `deeptools: ("bamcoverage",)` so a workflow that only names
   `bamCoverage`/`computeMatrix` still satisfies `deeptools`.
3. Implement the v3 judge: layers (a)–(d) as declared in the fixture
   `judging` block, the `method_steps` `any_of` check with the same
   boundary-aware matcher, and the vague-cell rule (empty `method_steps`
   required; a non-empty shape-valid list on a vague cell is a fixture error).
4. Add v3 to `INTENT_SETS` (the harness currently exposes v1/v2 only) and a
   provider-free contract test that asserts: every `requires` is named in the
   intent text, every `any_of` is non-empty, no step equals a `requires` name,
   no duplicate recipes within v3 or against v2, the vague shape rule holds,
   and the three deliberate negative controls (an `any_of` in a comment passes
   by design; a `forbids` absence fails; a vague cell with non-empty steps is
   rejected).
5. Re-run the mechanical checks after any fixture edit and record the new
   SHA-256 in the design/status and the campaign pre-registration.

---

## 5. Acceptable risks to disclose in the pre-registration

1. **Text presence is not execution.** A comment, `echo`, or dead branch
   satisfies any `any_of`; a flag can be in the wrong rule; the contract does
   not prove the workflow executes or that the output is scientifically
   valid. This is fully disclosed in the fixture and design; still requires a
   pre-registration statement.
2. **Explicit-default steps.** A correct pipeline that relies on a documented
   default for a parameter the prompt names can fail layer (d). Instances:
   rMATS `-t paired` and `--libType fr-unstranded`; Unicycler `--mode normal`;
   BUSCO `-m genome`; MaxBin2 `-markerset 107` / `-min_contig_length 1000`;
   MethylDackel `--minDepth 10`; SICER2 `-w 200 -g 600 -fdr 0.01`; Trim Galore
   `-q 20`/`--length 20`; FreeBayes `--min-alternate-count 2`; VarScan
   `--strand-filter 1`; GATK `--run-mode COHORT`; VEP `--assembly GRCh38` /
   `--sift b` / `--polyphen b`; deepTools `--referencePoint TSS`; Baysor
   `-m 10`; Cell Ranger chemistry is non-default; `--min-alternate-fraction
   0.2` is non-default. The pre-registration must say the method contract
   requires **explicit declaration** of the prompt's values, not merely a
   scientifically equivalent command. Cheap mitigations: add
   `reference-point` for deepTools (B13); where the value equals the default
   and an omission is unobservable, no mechanical fix exists — disclose.
3. **Short/generic `any_of` tokens.** The matcher is text presence; short
   tokens can be satisfied incidentally. Verified quality notes:
   - High genericness: `-j` (Genrich; any `-j` anywhere), `-B` (VarScan step
     after fix; could appear in another samtools command), `-C 2`/`-F 0.2`
     (FreeBayes after fix; could appear in another tool), `-f PASS`,
     `--map`, `--reference` (GLIMPSE2/WhatsHap), `filter_vep`,
     `highly_variable_genes`, `calculate_qc_metrics`, `getMethylDiff`,
     `align.seqs`, `classify.seqs`, `quickCluster`.
   - Moderate: `-w 200`, `-g 600`, `-fdr 0.01`, `-q 10`, `-l 1000`, `-l 18`,
     `-b 100`, `-t paired`, `-m genome`, `-s 3`, `-m 10`, `-e 0.1`, `--plus`,
     `--mode normal`, `--h1`/`--h2`, `--report-file`, `chrom.sizes`, `-X 2000`.
   - Distinctive (low risk): the long method flags and subcommands
     (`--chimSegmentMin`, `--run-mode`, `--make-unique`, `--rf-stranded`,
     `--tandem-repeats`, `--model_type=WGS`, `--chemistry=SC3Pv3`, etc.).
   The pre-registration should name the high-genericness tokens and state
   that invocation-aware matching is out of scope for this fixture.
4. **`forbids` is fail-closed over the whole artifact.** A correct bwa-meth
   workflow whose comments say "plain bwa" or "bwa-mem" fails the guard; a
   workflow that names only `bwa-meth`/`bwa meth`/`bwameth.py` passes (verified).
5. **Compound-token fidelity.** Boundary matching accepts a compound token
   (e.g. `filter_vep` satisfies `vep`, `pbsv call` satisfies `pbsv`,
   `chimera.vsearch` satisfies `vsearch`, `centrifuge-kreport` satisfies
   `centrifuge`, `STAR-Fusion` satisfies `star`). Method steps partly
   compensate; the residual is disclosed.
6. **Held-out exposure.** Publishing the fixture (it is committed on the
   research branch) makes it no longer held out to anyone who reads the repo.
   A real campaign must freeze the file and prevent pre-campaign inspection
   by the model under test (design §8 already says this).
7. **Vague theme overlap.** The three vague prompts share themes with v2's
   vague cells (QC, RNA DE, exome variants; max prompt similarity 0.250).
   They are excluded from the primary and are descriptive only; acceptable.
8. **Domain/tier labels.** `mgn-amrfinderplus` is a bacterial isolate, not
   metagenomics; the label is retained for v2 domain parity. `mgn-centrifuge-profiling`
   at hard is slightly generous and `mgn-mothur-16s` at medium slightly low;
   both defensible. Disclose domain/tier labels are stratification labels,
   not scientific classifications.
9. **Plumbing omissions.** MaxBin2 coverage-depth summary
   (`jgi_summarize_bam_contig_depths`), Juicer `-y`/`-z`, samtools `fixmate`
   before `markdup`, FastQC/MultiQC placement, Baysor→Squidpy AnnData glue,
   GATK cohort size, SHAPEIT cohort size are implicit expert knowledge, not
   named in the prompts and not gate-checked. A model can be "correct" at the
   declared level but non-executable without them. Disclose that layer (d)
   does not test execution.
10. **Parameter values are not numerically verified.** A step can pass with a
    literal token while the flag is attached to the wrong rule or a different
    value (e.g. `difference=25` in a comment). Text presence is the limit.

---

## 6. Held-out distinctness (v2 comparison)

- **Ids:** 0 overlap with v2's 36 ids.
- **Recipes:** 33 specified v3 intents, 33 unique normalized `requires`
  recipes, none equal to any of v2's 33 recipes (harness
  `requirement_group_key`). Shared utilities recur (samtools, STAR, fastp,
  MultiQC, bowtie2, bwa), but no full recipe and no principal method is
  reused. Highest tool-set Jaccard to v2 is 0.60 (`vc-deepvariant-wgs` vs
  `germline-variant`, `vc-freebayes-germline` vs `germline-variant`,
  `atac-genrich` vs `wgbs-bismark`), all utility-driven; the principal
  callers/methods differ (DeepVariant/FreeBayes vs bcftools; Genrich vs
  Bismark).
- **Prompts:** maximum word-Jaccard to any v2 intent is 0.276
  (`vc-freebayes-germline` vs `germline-variant`), followed by 0.273
  (`vc-deepvariant-wgs`, `chipseq-sicer2-broad`) and 0.262
  (`longread-pbsv-hifi`). All are same-assay-family pairs with different
  methods; no paraphrase or prompt-template reuse was found. Closest v3↔v3:
  0.214 (`qc-trimmomatic-pe` vs `qc-bbduk-phix`), 0.195
  (`assembly-unicycler` vs `assembly-hifiasm-hic`), both method-distinct.
- **Vague cells:** new text, same themes as v2's vague cells, excluded from
  the primary. Held-out distinctness for vague cells is not claimed.

Conclusion: the specified v3 set is plausibly held out from v2 and is not a
paraphrase set. The "no v2 tool chain is reused" wording in the fixture
description should be narrowed to the normalized-recipe claim (design §1 is
already precise).

---

## 7. Design-doc accuracy summary

Accurate claims verified:

- 36 intents, 12 domains, 5/14/17 tiers, 3 vague; §2 table matches the
  fixture row-for-row; per-domain counts mirror v2 exactly.
- No v2 id or normalized recipe reused; the method-distinctness examples
  (DeepVariant/FreeBayes, bwa-meth stack, Cell Ranger count + Scanpy vs
  STARsolo, scran/fastMNN vs Cell Ranger ARC, Juicer vs pairtools/cooler,
  pbsv vs sniffles2/Clair3) are correct.
- 116 steps, range 2–6; no step exactly a `requires` name; every `requires`
  named in its text; vague cells empty; only the WGBS `forbids`; compound
  exception protects bwa-meth spellings.
- The contract is honestly framed as text presence, not a scientific or
  execution judge; §8 discloses the main residuals and the held-out
  time-sensitivity.
- Citations are generally accurate; SICER2 cites the original SICER method
  (Zang 2009) plus docs, which is acceptable (SICER2 itself has no clearly
  established separate paper in the reference list).

Claims that are false or incomplete (details in §4.C):

1. SICER2 long options do not exist (false; `--window_size`,
   `--gap_size`, `--false_discovery_rate` are documented).
2. "No invented flags" (false: Chopper `--min_length`; documented long form
   `--minlength`).
3. §7 list sorted and complete (false: `vsearch` missing; 3 inversions).
4. Every intent names every method choice (false: miRDeep2 `-l 18`, a
   mapper.pl default, is not in the prompt).
5. §8 short/generic flag list is complete (incomplete; many short tokens and
   generic API/command alternatives are omitted).
6. §2 tier-split example is the only domain that differs (incomplete;
   rna-seq and metagenomics also differ).
7. Fixture description "no v2 tool chain is reused" (overstated; utilities
   recur).
8. §7 spelling-intent aliases are stated as if implemented; the current
   matcher does not accept `bwa-meth` for `bwameth`, `Cell Ranger` for
   `cellranger`, `sicer` for `sicer2`, or `run_MaxBin.pl` for `maxbin2`.
9. §4 rationales overclaim for fastMNN HVG space and conflate
   `DBA_DESEQ2`/`DBA_NORM_DESEQ2`; several rationales omit required plumbing
   (MaxBin2 depths, Juicer `-y`/`-z`, markdup fixmate).
10. Status text is pre-audit; it must be updated with the audit reference and
    the frozen hash.

---

## 8. Can the set be frozen?

**No at this commit. Yes after the must-fix A and C items, the schema-task
implementation (D), and §4.B (or an explicit, pre-registered disclosure that
downgrades those 12 steps to command/function-presence checks).**

Recommended freeze sequence:

1. Apply A1–A7 (7 edits; exact fixes above).
2. Apply B1–B12 (and B13 for atac); update the design's 116-step count and
   the per-intent rationales. If any B item is consciously accepted instead
   of fixed, the pre-registration must state that the affected step checks
   only command/function presence, not the declared parameter.
3. Apply C1–C10 (design/fixture-description corrections; the status section
   must record the audit and the final hash).
4. Implement D1–D5 in the harness before any generation: canonical v3 names
   (including `vsearch`), the four aliases, layers (a)–(d), the vague-cell
   rejection, and the contract test with negative controls.
5. Re-run the mechanical checks (shape, alignment, recipes, step-exact-name,
   design-table) and record the new SHA-256; freeze that file and prevent
   pre-campaign inspection.

With A+C+D only (B disclosed as residual), the set is technically freezable,
but layer (d) would contain 12 steps that can pass without the declared
parameter — I do not recommend that for a held-out scientific benchmark. The
fixes are cheap and preserve the intent texts' determinacy.

Severity ranking for triage: A1–A7 (blocking) > B2/B3/B5/B6/B9/B10/B11
(high: declared parameter untested) > B1/B4/B7/B8/B12/B13 (medium) > C
(documentation; cheap) > D (implementation; required for the campaign).

---

## 9. Sources (primary documentation used for contested flags)

- Trim Galore 2.7.0 CLI (`-q/--quality`, `-e/--error_rate`, `--stringency`,
  `--length`, `--paired`):
  https://github.com/FelixKrueger/TrimGalore/blob/master/src/cli.rs
- SICER2 options (`-w/--window_size`, `-g/--gap_size`,
  `-fdr/--false_discovery_rate`; executable `sicer`):
  https://zanglab.github.io/SICER2/
- SortMeRNA SILVA database file names (`silva-bac-16s-id90.fasta`, etc.) and
  current SILVA 138.2 release:
  https://github.com/sortmerna/sortmerna (docs traces, test data, README)
- miRDeep2 `mapper.pl` (`-l` default 18, `-k` adapter):
  https://github.com/rajewsky-lab/mirdeep2/blob/master/src/mapper.pl and
  https://www.mdc-berlin.de/content/mirdeep2-documentation
- rMATS-turbo `-t` only, default paired; `--libType` default fr-unstranded;
  `--variable-read-length`:
  https://github.com/Xinglab/rmats-turbo/blob/master/rmats.py
- Hifiasm Hi-C `--h1/--h2`:
  https://hifiasm.readthedocs.io/en/stable/
- WhatsHap `--tag=PS`/`--tag=HP`:
  https://whatshap.readthedocs.io/en/latest/guide.html and
  https://github.com/whatshap/whatshap/blob/main/doc/guide.rst
- deepTools `computeMatrix` `--referencePoint` (default TSS):
  https://deeptools.readthedocs.io/en/develop/content/tools/computeMatrix.html
- samtools mpileup `-B, --no-BAQ`:
  https://github.com/samtools/samtools/blob/develop/doc/samtools-mpileup.1
- FreeBayes `-C/--min-alternate-count`, `-F/--min-alternate-fraction`:
  https://github.com/freebayes/freebayes/blob/master/README.md
- Chopper `-q/--quality`, `-l/--minlength`:
  https://github.com/wdecoster/chopper/blob/master/src/main.rs and README
- Genrich short-only `-j`/`-e` (long_options only help/verbose/version):
  https://github.com/jsh58/Genrich
- MaxBin2 `-min_contig_length`, `-markerset 107` (Getopt::Long double-dash):
  https://github.com/envomics/MaxBin2 (README/usage; representative workflows)
- AMRFinderPlus `-O/--organism`, `--plus`:
  https://github.com/ncbi/amr/blob/master/amrfinder.cpp
- GATK GermlineCNVCaller `--run-mode COHORT`:
  https://github.com/broadinstitute/gatk/blob/master/src/main/java/org/broadinstitute/hellbender/tools/copynumber/GermlineCNVCaller.java
- Cell Ranger chemistry `SC3Pv3`:
  https://github.com/10XGenomics/cellranger/blob/master/lib/rust/cr_wrap/src/chemistry_arg.rs
- Baysor `-s/--scale`, `-m/--min-molecules-per-cell`:
  https://github.com/kharchenkolab/Baysor/blob/main/docs/cli.md
- pbsv `discover --tandem-repeats`, `pbsv call`:
  https://github.com/PacificBiosciences/pbsv/blob/master/README.md
- Juicer `-s`, `-p chrom.sizes`, `-y`, `-z`:
  https://github.com/aidenlab/juicer/blob/master/CPU/juicer.sh

---

## Delta re-audit (commit 96161ed6)

The fixes to this audit were applied at commit `96161ed6` (fixture SHA-256
`0f12e0f9ad0a967df353d0e60b681627a792593c669699d3bb3ee4a461ba2d8a`; only
the fixture and design changed). The scoped delta re-audit is recorded in
`/tmp/v3-intent-delta-audit.md`:

- A1–A7 and B1–B13 are applied and correct; C corrections are substantially
  complete; shape/alignment/recipe/duplicate checks pass (125 steps, range
  2–7, sorted 61-token union including `vsearch`).
- Delta verdicts: 34 SOUND, 0 AMBIGUOUS, 2 GATE-UNFAIR (both newly introduced
  by the B7/B11 tightening: SHAPEIT5 build-38 map naming `b38`, and VEP
  `IMPACT =`/`eq` operator synonyms), 0 FLAWED, 0 DUPLICATE.
- Remaining must-fix: add `b38` to `shapeit5-map-grch38.any_of`; add
  `IMPACT=HIGH` (optionally `IMPACT eq HIGH`) to
  `vep-filter-high-impact.any_of`; then re-hash/update status.
- Freeze: no at the current hash; yes after those two one-token fixes plus the
  status/audit-archive update, with the residual risks disclosed.

<!-- ==================== Part 2: delta re-audit ==================== -->

# Delta re-audit — v3 intent audit fixes (issue #1445 L4)

Scope: scoped re-audit of the fixes applied after the first audit. Read-only; no
provider; no campaign. Judge branch is separate and is not audited here.

## 0. Verification of the revision

- Branch: `research/1445-l4-intents-v3`; head
  `96161ed69b32cd3bfdb949403a40ebe698c3a03c`; parent
  `b5b05915df233bb03e37534853a7d4efc955ae27` (verified `git cat-file`, `git log`).
- Diff `b5b05915..96161ed6` changes **only**:
  `eval/frontier/intents-v3.json` and `eval/frontier/intents-v3-design.md`
  (verified `git diff --name-status`).
- New fixture SHA-256:
  `0f12e0f9ad0a967df353d0e60b681627a792593c669699d3bb3ee4a461ba2d8a`
  (computed with `git show 96161ed6:eval/frontier/intents-v3.json | shasum -a 256`;
  matches the coordinator's value and the design's stated hash).
- Old hash re-verified as `b46218fd…b81d5`.

## 1. Shape and mechanical re-checks (new fixture)

| Check | Result |
| :--- | :--- |
| 36 rows, 12 domains, 5 easy / 14 medium / 17 hard | PASS |
| 3 vague cells (`vague-qc-basic`, `vague-rnaseq-de`, `vague-variant-exome`), empty `requires` and `method_steps`, no `forbids` | PASS |
| 33 specified intents | PASS |
| 125 steps total, range 2–7 (max `scrna-fastmnn-integration`) | PASS; design §5's "125 steps, range 2-7" matches |
| Unique ids; no v2 id overlap | PASS |
| Every `requires` named in its intent text (harness boundary matcher) | PASS (0 misaligned) |
| 33 unique normalized recipes; no v2 recipe collision | PASS |
| No `any_of` string exactly equals a `requires` name | PASS |
| Only `meth-bwameth-methylkit` declares `forbids` (`bwa`); compound exception still protects `bwa-meth`/`bwa meth`/`bwameth.py` | PASS |
| Design §2 composition table vs fixture | PASS |
| Design §7 canonical list: sorted 61-token union, includes `vsearch` | PASS (verified exact union and sort) |
| New `any_of` spellings are real | PASS except the two noted in §4 below |

No new structural defect, duplicate, or recipe collision was introduced.

## 2. A1–A7 (blocking fixes) — verified

| Fix | Verification |
| :--- | :--- |
| A1 miRDeep2 `-l 18` | Intent text now says "discarding collapsed reads shorter than 18 nt (-l 18)". The step is determinate; AMBIGUOUS resolved. |
| A2 Trim Galore `--error_rate` | `trim-galore-error-rate.any_of` = `["-e 0.1", "--error_rate 0.1"]`. Trim Galore 2.7.0 documents `-e/--error_rate`; real. |
| A3 Chopper `--minlength` | `chopper-min-length.any_of` = `["-l 1000", "--minlength 1000"]`. Chopper's documented long form is `--minlength`; the invented `--min_length` is gone. Real. |
| A4 SortMeRNA SILVA stems | Added `silva-bac-16s-id90`, `silva-arc-16s-id95`, `silva-euk-18s-id95`, `silva-euk-28s-id98`, `silva-bac-23s-id98`, `silva-arc-23s-id98` (keeping `silva-138`/`silva_138`). Real SortMeRNA v4 database stems (SILVA 138.x). |
| A5 FreeBayes short forms | `-C 2` added to min-alt-count; `-F 0.2` and `-F 0.20` added to min-alt-fraction. Real documented short forms. |
| A6 samtools `-B` | Added to `mpileup-no-baq.any_of`. Real (`-B, --no-BAQ`). |
| A7 SICER2 long forms | `--window_size 200`, `--gap_size 600`, `--false_discovery_rate 0.01` added. Real documented forms. |

No new GATE-UNFAIR is introduced by A1–A6. A7 is correct. The new steps
below introduce two narrow over-constraints, which are the only remaining
fairness findings.

## 3. B1–B13 (contract-quality fixes) — verified

All applied and now check the declared parameter rather than a generic call:

- **B1** bbduk split: `qtrim=rl` and `trimq=10` are separate steps. PASS.
- **B2** scanpy mito: bare `calculate_qc_metrics` removed; only `qc_vars`. PASS.
- **B3** scanpy HVG: bare `highly_variable_genes` removed; only `n_top_genes=2000`. PASS.
- **B4** scater split: `addPerCellQC`/`perCellQCMetrics` plus a separate `scater-mito-fraction` step with `MT-`/`mito`. PASS (text-presence residual noted below).
- **B5** scran split: `quickCluster` and `computeSumFactors` are separate steps. PASS.
- **B6** hifiasm split: `--h1` and `--h2` are separate steps. PASS.
- **B7** SHAPEIT5 split: `shapeit5-genetic-map` now only requires `--map`, and a separate `shapeit5-map-grch38` checks `GRCh38`/`hg38`. **INCOMPLETE: missing `b38`** (see §4).
- **B8** GLIMPSE2 split: `glimpse2-reference-panel` now only `--reference`; `glimpse2-panel-1000g` checks `1000 genomes`/`1000g`/`1000gp`/`1kg`. PASS (token-presence residual noted).
- **B9/B10** mothur splits: `mothur-silva-reference` (`silva`) and `mothur-rdp-taxonomy` (`rdp`/`trainset`) added; command steps reworded. PASS (token-presence residual).
- **B11** VEP tightened: bare `filter_vep` removed; `IMPACT is HIGH` kept. **INCOMPLETE: documented operator synonyms `IMPACT = HIGH` / `IMPACT eq HIGH` are rejected** (see §4).
- **B12** methylKit split: `methylkit-difference` (`difference=25`) and `methylkit-qvalue` (`qvalue=0.01`) are separate steps; bare `getMethylDiff` removed. PASS.
- **B13** deepTools: `reference-point` added, so the canonical default-TSS invocation passes. PASS (an explicit non-TSS reference point would also pass; disclosed residual).

No split is over-constrained except B7 (b38) and B11 (filter operator). The
remaining token-presence weaknesses (B4 mito, B8 panel, B9/B10 databases, B13
reference point, and B7's build token) are the known limits of a text-presence
contract; the revision's §8 should name them explicitly (it names the general
text-presence limit; B7's §4 claim is still too strong, see §5).

## 4. Remaining must-fix (two one-token additions)

### M1. `vc-shapeit-whatshap-phasing` / `shapeit5-map-grch38` — over-constrained (GATE-UNFAIR)

`any_of` is `["GRCh38", "hg38"]`, but SHAPEIT5's official genetic maps are
distributed and named by **build-38** (`genetic_maps.b38.tar.gz`,
`chr1.b38.gmap.gz`), and the official UKB tutorial's canonical command is:

`SHAPEIT5_phase_common --input $INP --map /path/chr${CHR}.b38.gmap.gz --output $OUT --region chr${CHR} --thread 16`

That command contains no `GRCh38`/`hg38` token, so the new step fails a
canonical, documented SHAPEIT5 workflow. **Fix:** add `"b38"` to the any_of
(fixture lines 822–827). (The matcher's boundary rules match
`chr1.b38.gmap.gz` and `genetic_maps.b38.tar.gz`.) Also soften the §4 claim
"so the declared build is actually checked" (design line 291): the step checks
that a build token appears anywhere in the artifact (it is not tied to the
`--map` argument); this is a text-presence limit and should be stated as such.
Suggested wording: "`GRCh38`/`hg38`/`b38` names the matching assembly build
(the artifact must name the build; this is text presence, not a tie to the
`--map` argument)."

### M2. `vc-vep-annotation` / `vep-filter-high-impact` — over-constrained (narrow GATE-UNFAIR)

`any_of` is `["IMPACT is HIGH"]` (fixture lines 748–752). `filter_vep`
documents `is`, `=`, and `eq` as synonyms for string equality; `IMPACT = HIGH`
and `IMPACT eq HIGH` are valid documented filters but are rejected. **Fix:**
add `"IMPACT=HIGH"` (separator flexibility covers `IMPACT = HIGH`) and
optionally `"IMPACT eq HIGH"`. The standard `is` form remains accepted.
Design §4 (lines 273–279) should mention the accepted operator forms.

### M3. Process (not a fixture defect, required for a clean freeze)

- After M1/M2, re-hash the fixture and re-run the mechanical checks; record the
  new SHA-256.
- Update the fixture `description` and design `Status`/§8, which currently say
  "the audit's delta re-check is outstanding" (now stale), and cite the delta
  audit. Any fixture-description edit changes the hash, so do the status edit
  and the two token edits in the same revision, then freeze that hash.
- The design cites the audit at `/tmp/v3-intent-audit.md`, an ephemeral path.
  Archive the first audit and this delta audit in a durable repo location
  (e.g. `docs/superpowers/audits/`) and cite that path, or state in the
  pre-registration where the audit record lives.

## 5. Remaining risks / disclosure items (no further fixture edit required)

- **B7 build token is still text presence.** Even after adding `b38`, the
  `GRCh38`/`hg38`/`b38` token can come from a reference-genome path or a
  comment, not the `--map` value. Correct for the text-presence contract;
  disclose and soften the "actually checked" wording.
- **B8 panel, B9/B10 databases, B4 mito, B13 reference point** are token
  checks over the whole artifact; a mention in a comment can satisfy them.
  This is the global text-presence residual (design §8) and should be named
  per split.
- **Low residual spellings.** `1000genomes` (no separator) would not match the
  `1000 genomes`/`1000g`/`1000gp`/`1kg` set; methylKit's `getMethylDiff` can be
  called positionally (`getMethylDiff(obj, 25, 0.01)`) or with `qvalue=1e-2`,
  which the named-parameter steps do not accept; Scanpy's
  `n_top_genes=2_000` would not match `n_top_genes=2000`. Named/standard forms
  are what the prompts and tutorials use, so these are low residuals, not
  blockers; add tokens only if the campaign wants to be maximally permissive.
  The M1/M2 items are the only documented, canonical spellings currently
  rejected.
- **Explicit-default class** is unchanged and now disclosed in design §8
  (rMATS `-t paired`/`--libType`, Unicycler `--mode normal`, BUSCO `-m genome`,
  MaxBin2 defaults, MethylDackel `--minDepth 10`, SICER2 defaults, Trim Galore
  defaults, FreeBayes count 2, VarScan `--strand-filter 1`, GATK
  `--run-mode COHORT`, VEP defaults, deepTools TSS, Baysor `-m 10`, miRDeep2
  `-l 18` now named in the prompt). The pre-registration must state the
  contract requires explicit declaration.
- **Short/generic tokens** are now listed in design §8 (including `-B`, `-C`,
  `-F`, `-q`, `-l`, `-w`, `-g`, `-fdr`, `-s`, `-m`, `-b`, `-t`, `-e`, `-O`,
  and bare command/function names). Accepted with disclosure.
- **Aliases remain a separate-branch dependency.** The judge branch must add
  `bwameth`→`bwa-meth`, `cellranger`→`cell ranger`, `sicer2`→`sicer`,
  `maxbin2`→`run_maxbin`, and retain `deeptools`→`bamCoverage`; without them
  the fidelity layer false-negatives correct artifacts. The design now states
  this correctly (§7).
- **`forbids` fail-closed** over the whole artifact remains; design §8 now
  states it.
- **Held-out exposure** and **vague theme overlap** remain as before; vague
  cells are excluded from the primary.
- **Design-doc accuracy** is now substantially corrected: SICER2 long forms,
  Chopper `--minlength`, the sorted 61-token union including `vsearch`, the
  three-domain tier example, the alias gaps, the fastMNN HVG overclaim, the
  DBA_DESEQ2/DBA_NORM_DESEQ2 distinction, the MultiQC presentation caveat,
  plumbing omissions, and the audit status are all addressed. Remaining
  wording issues are M1's "actually checked" and the stale delta-status text
  (M3).

## 6. Delta verdict counts (new fixture, before M1/M2)

| Verdict | Count | Intents |
| :--- | ---: | :--- |
| SOUND | **34** | 31 specified + 3 vague |
| AMBIGUOUS | **0** | — (A1 fixed) |
| GATE-UNFAIR | **2** | `vc-shapeit-whatshap-phasing` (b38), `vc-vep-annotation` (`=`/`eq` operator) |
| FLAWED | **0** | — |
| DUPLICATE | **0** | — |

After M1 and M2, all 36 are SOUND at intent level. The previous 1 AMBIGUOUS
and 6 GATE-UNFAIR findings are resolved; the two current GATE-UNFAIR findings
are newly introduced by the B7/B11 split tightening, not by the original
fixture.

## 7. Freeze decision

**No at hash `0f12e0f9…` as-is**, because the two canonical documented
workflows above still fail layer (d). **Yes after M1 + M2** (add `b38` and
`IMPACT=HIGH`, optionally `IMPACT eq HIGH`), followed by M3 (re-hash, update
the stale status, archive the audits) and the separate judge-branch alias
work. If the VEP `=`/`eq` synonym is deliberately declared out of scope in the
pre-registration, M1 (`b38`) is the only blocking fixture fix; I recommend
fixing both because each is a one-token change and both are documented,
scientifically correct spellings.

Residual risks after M1/M2 are the text-presence limits, the explicit-default
class, short/generic tokens, the fail-closed `forbids` guard, alias
availability in the judge branch, held-out exposure, and the loose
domain/tier labels — all disclosed in design §8 (with the M1 wording fix) and
acceptable for a frozen fixture.

## 8. Sources for the two new findings

- SHAPEIT5 official tutorial (b38 map names and canonical phase_common
  command): https://odelaneau.github.io/shapeit/docs/tutorials/ukb_snp_array/
  and https://odelaneau.github.io/shapeit/docs/tutorials/ukb_wgs/
- Ensembl VEP filter_vep syntax (operators `is`, `=`, `eq`):
  https://jun2026.archive.ensembl.org/info/docs/tools/vep/script/vep_filter.html

<!-- ==================== Part 3: freeze reconciliation addendum ==================== -->

# Freeze reconciliation addendum — v3 fixture hash lineage (issue #1520 OPT-15)

Date: 2026-12-06. Documentation-only addendum appended to this archive;
Parts 1 and 2 above are unchanged. Purpose: Part 2 approved freeze
conditionally ("yes after M1 + M2"), but no record tied the resulting
bytes to that pre-approval, so the campaign bytes were audited only by
inference. This addendum closes the lineage with a mechanical diff and
states the process rule for future campaigns. The fixture
`eval/frontier/intents-v3.json` is NOT edited (any edit would change its
hash and void the campaign identity).

## 1. Exact-hash chain (mechanically verified 2026-12-06)

Every state below was re-verified in the merged main history by fetching
the PR #1465 head commits from the origin remote and hashing the blob
directly (`git show <commit>:eval/frontier/intents-v3.json | shasum -a
256`):

| State | Commit | Fixture SHA-256 | Record |
| :--- | :--- | :--- | :--- |
| Authored set | `b5b05915df233bb03e37534853a7d4efc955ae27` | `b46218fd3b4e8320cce28e2c50b0b2657a8f86a6f303aeeb8745e5079a9b81d5` | Part 1 (artifacts audited) |
| A1–A7 + B1–B13 + C applied | `96161ed69b32cd3bfdb949403a40ebe698c3a03c` | `0f12e0f9ad0a967df353d0e60b681627a792593c669699d3bb3ee4a461ba2d8a` | Part 2 (§0, verification of the revision) |
| M1 + M2 tokens applied, audits archived | `524c8f7e79bb20e097fac2f6b1ff22f962103e45` | `5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954` | This addendum |
| Squash-merged to main (PR #1465) | `73761f7e7ef815cafde90e9e9c0030b9896d5ce3` | `5c7d882a…` (blob byte-identical to `524c8f7e`) | `git diff --stat 524c8f7e -- eval/frontier/intents-v3.json` is empty |

The intermediate commits are not reachable from main (PR #1465 was
squash-merged and the branch deleted); they were fetched from the origin
remote by SHA for this verification. The working-tree fixture at
verification time hashed to
`5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954` and
was byte-identical to the `524c8f7e` blob.

## 2. The delta is exactly the two pre-approved tokens plus the M3 status edit

`git diff 96161ed6 524c8f7e -- eval/frontier/intents-v3.json` contains
three hunks and nothing else:

1. `description` field: the sentence "the audit's delta re-check is
   outstanding and the set has NOT been frozen" was replaced by the
   delta-re-audit outcome sentence ending "freeze is proposed but not yet
   executed" (Part 2 §4 M3's required status edit, made in the same
   revision as the tokens so the frozen hash carries an accurate
   description).
2. `vep-filter-high-impact.any_of`: added `"IMPACT=HIGH"` and
   `"IMPACT eq HIGH"` (Part 2 §4 M2 — both the required and the optional
   token were taken).
3. `shapeit5-map-grch38.any_of`: added `"b38"` (Part 2 §4 M1).

No intent id, `requires`, step count, tier, domain, or any other
`any_of` set changed. The same commit `524c8f7e` also created this
archive file and edited `intents-v3-design.md` (M3 citation/status
edits), matching Part 2 §4 M3's "do the status edit and the two token
edits in the same revision, then freeze that hash".

## 3. Freeze execution and campaign use

- `524c8f7e` (2026-11-30T20:30:33+08:00) applied the tokens; `73761f7e`
  (PR #1465, 2026-11-30T20:59:40+08:00) merged them to main.
- The pre-registration
  (`eval/frontier/GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md`,
  §"Fixture" and §execution-record table) pinned the full hash
  `5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954`
  before any model ran.
- The campaign (start 2026-11-30T17:01:15Z, after the merge) used those
  bytes; its report pins the same hash as the instrument intent fixture
  (`docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md`
  §2.1, "Intent fixture").
- Lineage summary: `b46218fd` (Part 1: 29 SOUND / 1 AMBIGUOUS /
  6 GATE-UNFAIR / 0 FLAWED / 0 DUPLICATE) → A1–A7 + B1–B13 + C →
  `0f12e0f9` (Part 2: 34 SOUND / 0 AMBIGUOUS / 2 GATE-UNFAIR; freeze
  approved only after M1 + M2) → M1 + M2 applied exactly as pre-approved,
  plus the M3 status/archival edits → `5c7d882a` (frozen; campaign
  bytes).

## 4. Design-doc status correction (2026-12-06)

`eval/frontier/intents-v3-design.md` (Status and §8) said the freeze was
"proposed but not yet executed" — accurate when written at `524c8f7e`,
stale after the campaign. On 2026-12-06 the design doc was corrected to
record the executed freeze (this change is documentation, not fixture
evidence; the design doc was never a frozen artifact). The same frozen
sentence remains inside the fixture's `description` field and stays:
editing it would change the hash and void the campaign identity. The
fixture `description` is superseded by this addendum and the corrected
design-doc Status.

## 5. Frozen-stats note: `is_primary_contrast` vs the per-provider primary

Without rewriting any frozen statistic: in the committed sanitized
instrument output
`docs/superpowers/audits/data/ai-synthesis-ablation-v3-20261201-010115-stats.json`,
the pooled comparison `comparisons.arm_c_vs_arm_b` carries
`is_primary_contrast = true`, while the pre-registered top-level
`primary_test` is `exact_two_sided_mcnemar_holm_per_provider` — the
primary Arm B vs Arm C tests are per provider alias, and the pooled
provider-stratified test is the pre-registered secondary (campaign
report §1 question 2 and §4). The `is_primary_contrast` flag marks the
instrument's pooled contrast row and must not be read as "the primary
outcome". Future instruments should make the flag's population explicit
(e.g. name the test population beside the marker), and a validator
asserting marker-vs-plan consistency is desirable; that validator is a
code change deferred from this documentation-only item (issue #1520
OPT-15), to be picked up with the next campaign-planning work.

**2026-12-10 amendment:** the committed instrument reports the pooled
statistic as `pooled_sign_test`; the phrase "provider-stratified" above
records the frozen plan's original label, not a separate stratified
p-value. See pre-registration §18 (`post_data_label_correction`). The
numeric result is unchanged and the van Elteren sensitivity remains
reported alongside the pooled test.

## 6. Process rule for future campaigns (recorded)

A fixture's recorded hash must match a committed audit record for that
exact hash before a campaign starts. Pre-approval of edits (Part 2's
"Yes after M1 + M2") is not a substitute: the post-edit bytes need their
own committed record naming the final hash — a re-audit, a delta
confirmation like this addendum, or a pre-registration that pins the
full hash together with the diff evidence. Indirect lineage leaves the
campaign bytes audited by inference and is not acceptable for a held-out
claim.
