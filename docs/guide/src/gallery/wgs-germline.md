# 07 — WGS Germline Variant Calling

A complete whole-genome sequencing (WGS) germline variant calling pipeline following GATK best practices: QC → alignment → deduplication → BQSR → variant calling → joint genotyping → VQSR → annotation.

!!! info "Concepts Covered"
    - GATK best-practices workflow
    - Twelve-rule cohort DAG with a branching VQSR path
    - Cohort joint genotyping with CombineGVCFs
    - Per-sample rule expansion and `expand_inputs` fan-in
    - Mixed environments (conda, singularity)
    - Clinical-review-oriented variant annotation with VEP
    - Report configuration with provenance tracking

## Pipeline Overview

```mermaid
graph TD
    A[fastp_qc] --> B[bwa_mem2_align]
    B --> C[mark_duplicates]
    C --> D[base_recalibration]
    D --> E[haplotype_caller]
    E --> F[combine_gvcfs]
    E --> G[genotype_gvcfs]
    F --> G
    G --> H[vqsr_snps]
    G --> I[apply_vqsr_snps]
    H --> I
    I --> J[vqsr_indels]
    I --> K[apply_vqsr_indels]
    J --> K
    K --> L[annotate_variants]
```

This is the **template DAG** — the unexpanded graph `oxo-flow graph` prints
(one node per `[[rules]]` entry). Edges come from input/output matching, the
`expand_inputs` pattern of `combine_gvcfs`, and `depends_on`; run
`oxo-flow graph --expanded` or `dry-run` for the expanded runtime DAG. Two
details are worth reading carefully:

- `haplotype_caller` → `genotype_gvcfs` exists **only in the template graph**.
  `genotype_gvcfs` reads the concrete path `variants/cohort.g.vcf.gz`, and
  template-level inference compares concrete inputs against each producer's
  output template `variants/{sample}.g.vcf.gz` by best-effort regex matching,
  so it links the per-sample caller directly. After per-sample expansion the
  cohort GVCF is produced by `combine_gvcfs`, and `genotype_gvcfs` depends on
  `combine_gvcfs` alone.
- `apply_vqsr_snps` → `vqsr_indels` and the direct `apply_vqsr_snps` →
  `apply_vqsr_indels` edge both exist: `vqsr_indels` reads the SNP-filtered VCF
  (`apply_vqsr_snps`), and `apply_vqsr_indels` reads that VCF plus the INDEL
  model that `vqsr_indels` builds.

See [Fan-out vs Fan-in](../reference/wildcards.md#fan-out-vs-fan-in) for how
the two expansion mechanisms differ.

**Steps:**

1. **fastp_qc** — Read quality control and adapter trimming
2. **bwa_mem2_align** — Paired-end alignment with BWA-MEM2 (faster than BWA-MEM)
3. **mark_duplicates** — Mark PCR and optical duplicates with GATK MarkDuplicates
4. **base_recalibration** — Base quality score recalibration (BQSR) using known variant sites
5. **haplotype_caller** — Per-sample variant calling in GVCF mode
6. **combine_gvcfs** — Combine the per-sample GVCFs into a cohort GVCF
7. **genotype_gvcfs** — Joint genotyping across the cohort
8. **vqsr_snps** — Variant Quality Score Recalibration (VQSR) for SNPs
9. **apply_vqsr_snps** — Apply the VQSR model to filter the cohort's SNPs
10. **vqsr_indels** — Variant Quality Score Recalibration (VQSR) for INDELs
11. **apply_vqsr_indels** — Apply the VQSR model to filter the cohort's INDELs
12. **annotate_variants** — Functional annotation with Ensembl VEP

## Workflow Definition

```toml
# examples/gallery/07_wgs_germline.oxoflow
--8<-- "examples/gallery/07_wgs_germline.oxoflow"
```

!!! note "Read Group Escape Sequences"
    The shell here builds the read group with `printf '@RG\tID:...'` —
    note the single `\t` in the TOML source. Inside the `"""` TOML string
    a `\t` escape becomes a real TAB character, so the shell's `printf`
    receives an actual tab in the format string and emits it verbatim.
    bwa-mem2 writes that read group line into the SAM header with real
    tabs — the delimiter it expects between read group fields.

!!! note "Why `input = []` + `expand_inputs` — not `{sample}` in `input`"
    `combine_gvcfs` must run **once**, with all per-sample GVCFs in its
    input list. `expand_inputs` does exactly that: the engine splits the
    injected `config.samples_list` (`"NA12878,NA12879,NA12880"`) into its
    three values, substitutes each into the pattern, and appends the three
    paths to the rule's input list — while the rule itself stays **one task**.

    Writing `input = ["variants/{sample}.g.vcf.gz"]` instead would have the
    opposite effect: `{sample}` clones the rule once per sample, producing
    three one-sample combines that all write the same output file.

    Full mechanics: [Fan-out vs Fan-in](../reference/wildcards.md#fan-out-vs-fan-in),
    [Gathering Inputs with `expand_inputs`](../reference/wildcards.md#gathering-inputs-with-expand_inputs),
    and the [field reference](../reference/workflow-format.md#expand-inputs).

!!! note "About `[report]` in this workflow"
    The example file's `[report]` section (at the bottom of the included
    TOML above) acts as a whitelist filter over the
    engine's built-in section IDs (`universal`, `execution-status`,
    `failure-diagnosis`, `ai-repair`, `clinical-compliance`, `workflow-info`, `commands`,
    `rule-captions`, `file-manifest`, `environment`, `metrics`,
    `aggregate-metrics`, `sample-matrix`, `provenance`,
    `task-summary`, `software-versions`). The six names there are
    built-in generator IDs — a report generated from this workflow
    includes all six sections. The output format itself is chosen on
    the CLI with `--format`/`-f`. See [the report
    command](../commands/report.md) for the supported surface.

### Sample Expansion

The `[[sample_groups]]` table is the single source of truth for the cohort:

- Rules with `{sample}` in their paths (fastp_qc through haplotype_caller)
  are expanded once per sample: `fastp_qc_cohort_NA12878`, and so on.
- The engine merges all sample sources into `config.samples_list`
  (`"NA12878,NA12879,NA12880"`), and `combine_gvcfs` references it in
  `expand_inputs` to collect the three per-sample GVCFs — no duplicate
  sample list is needed anywhere else.

See the [wildcards reference](../reference/wildcards.md) for the complete
mechanics of per-sample expansion and `expand_inputs`.

## Clinical Considerations

### BQSR (Base Quality Score Recalibration)

BQSR corrects systematic errors in base quality scores assigned by the sequencer. It uses known variant sites (dbSNP, Mills indels) to distinguish true variants from sequencing artifacts. BQSR can improve calibration for suitable cohorts, but this example is not a validated clinical assay and does not establish clinical accuracy.

### GVCF Mode

HaplotypeCaller runs in GVCF mode (`-ERC GVCF`) to produce genomic VCFs that contain information about both variant and reference-confident sites. This enables downstream joint genotyping across cohorts without re-running variant calling.

The `combine_gvcfs` rule merges the per-sample GVCFs into a single cohort GVCF (`variants/cohort.g.vcf.gz`), and `genotype_gvcfs` performs joint genotyping across the cohort in one run.

### VQSR (Variant Quality Score Recalibration)

Instead of fixed hard filters, the pipeline demonstrates VQSR for research and clinical-review workflows:

1. **vqsr_snps** — GATK VariantRecalibrator builds a recalibration model from annotation features (QD, MQ, MQRankSum, ReadPosRankSum, FS, SOR), using hapmap, omni, and 1000G as training/truth resources and dbSNP as a known-sites resource.
2. **apply_vqsr_snps** — GATK ApplyVQSR applies the SNP model at `--truth-sensitivity-filter-level 99.7`, retaining high sensitivity while filtering false positives.
3. **vqsr_indels** — VariantRecalibrator builds a recalibration model for INDELs using the Mills gold-standard indels as the training/truth resource.
4. **apply_vqsr_indels** — GATK ApplyVQSR applies the INDEL model at `--truth-sensitivity-filter-level 99.7` to produce the final filtered variant set.

VQSR adaptively models the variant quality profile rather than applying fixed thresholds, which generally preserves more true variants than hard filtering.

!!! note "VQSR assumes a large callset"
    GATK recommends VQSR for cohorts of roughly 30+ samples, where enough
    sites are available to train the model reliably. For a small cohort
    like the three samples here, GATK instead recommends hard filtering
    with VariantFiltration (e.g. `QD < 2.0`, `FS > 60.0`, `MQ < 40.0` for
    SNPs). The example keeps VQSR to demonstrate the tool; match the
    filtering strategy to your cohort size. The engine's scientific
    preflight flags this automatically: `oxo-flow dry-run` emits
    `SCI-VQSR-COHORT` for small-cohort VQSR runs, so a pilot never wastes
    compute failing at this step for scientific reasons.

!!! note "GATK writes index files the example does not declare"
    GATK steps emit `.tbi` (and `.idx`) sidecar files next to their VCF
    outputs — `variants/cohort.genotyped.vcf.gz` also produces
    `variants/cohort.genotyped.vcf.gz.tbi`.
    This example's `output` lists declare only the data files (the
    variant-calling tutorial declares the `.tbi` counterparts for its
    Mutect2 chain). Declaring index outputs is optional, but undeclared
    sidecars escape freshness tracking and `oxo-flow clean`; declare them
    when incremental resume over these steps matters.

!!! warning "Live-tested: VariantRecalibrator also needs annotation *variance*, not just samples"
    Even with training resources in place, VariantRecalibrator hard-fails
    when any `-an` annotation has **zero variance across the callset**:

    ```
    A USER ERROR has occurred: Bad input: Found annotations with zero
    variance. They must be excluded before proceeding.
    ```

    On the live-test fixture (20 variants from 3 samples called on a
    mini-genome) the run died here: every variant aligned with MAPQ 60, so
    `MQ` had `standard deviation = 0.00` and `MQRankSum` had
    `mean = 0.00` — two of the six SNP annotations carried no information.
    This is not a mini-genome artifact: any narrow target (small capture
    region, single exon panel) can produce constant-annotation callsets.
    If you hit it, either drop the offending annotations
    (`-an QD -an FS -an SOR` only) or switch the whole chain to hard
    filtering (`gatk VariantFiltration`), which is the documented
    alternative for small callsets anyway.

    Cohort size is not the only prerequisite: VariantRecalibrator also
    needs enough *variants* to train the Gaussian mixture model. A
    cohort-scale run restricted to a small interval list (or a mini-genome
    reference for testing) can still starve the trainer even with 30+
    samples — in that case hard filtering is again the right fallback.
    For INDELs the analogous hard-filter thresholds are
    `QD < 2.0`, `FS > 200.0`, `ReadPosRankSum < -20.0`.

## Running the Workflow

### Run

Samples come from the `[[sample_groups]]` block in the workflow file (edit the list to match your data, or pass `--samples` on the CLI). Each sample needs a paired FASTQ under `raw/`, named `{sample}_R1.fastq.gz` / `{sample}_R2.fastq.gz`.

The `[config]` block points at seven GRCh38 reference assets that you must provision before running (paths are examples — edit them to your layout):

| Config key | Used by | Typical resource |
|------------|---------|------------------|
| `reference` | all GATK rules, bwa-mem2 | reference FASTA **plus** BWA-MEM2 index, `.fai`, and `.dict` |
| `known_sites` (dbSNP) | BQSR, VQSR resources | `dbsnp_146.hg38.vcf.gz` (with `.tbi`) |
| `known_indels` | BQSR, INDEL VQSR training | `Mills_and_1000G_gold_standard.indels.hg38.vcf.gz` |
| `intervals` | HaplotypeCaller `-L` | `wgs_calling_regions.hg38.interval_list` |
| `hapmap` | VQSR SNP truth set | `hapmap_3.3.hg38.vcf.gz` |
| `omni` | VQSR SNP training | `1000G_omni2.5.hg38.vcf.gz` |
| `thousand_g` | VQSR SNP training, BQSR | `1000G_phase1.snps.high_confidence.hg38.vcf.gz` |

The VEP step runs with `--offline --cache`, which requires a local VEP cache for GRCh38 (install it once with `vep_install -a cache -s homo_sapiens_merged_vep_110_GRCh38` or the matching installer for your VEP version — the conda env pins `ensembl-vep=110.1`).

```bash
oxo-flow run examples/gallery/07_wgs_germline.oxoflow -j 2
```

!!! warning "Small cohorts will stop at VQSR"
    With the default three-sample cohort, both `vqsr_snps` and
    `vqsr_indels` fail for scientific reasons (VariantRecalibrator needs
    ~30+ samples to train). `oxo-flow dry-run` flags this up front with
    `SCI-VQSR-COHORT` — for a small pilot, either stop before VQSR with
    `-t annotate_variants`-style task selection or switch to hard
    filtering (see the note above).

### Validate

```bash
$ oxo-flow validate examples/gallery/07_wgs_germline.oxoflow
✓ examples/gallery/07_wgs_germline.oxoflow — 12 rules, 14 dependencies
```

### Resource Summary

| Rule | Threads | Memory | Environment |
|------|---------|--------|-------------|
| fastp_qc | 8 | 16G | conda |
| bwa_mem2_align | 16 | 32G | conda |
| mark_duplicates | 4 | 16G | singularity |
| base_recalibration | 4 | 16G | singularity |
| haplotype_caller | 4 | 16G | singularity |
| combine_gvcfs | 4 | 16G | singularity |
| genotype_gvcfs | 4 | 16G | singularity |
| vqsr_snps | 4 | 16G | singularity |
| apply_vqsr_snps | 4 | 8G | singularity |
| vqsr_indels | 4 | 16G | singularity |
| apply_vqsr_indels | 4 | 8G | singularity |
| annotate_variants | 4 | 16G | conda |

## What's Next?

Move on to [Multi-Omics Integration](multiomics.md) for a complex pipeline that combines WGS, RNA-seq, and methylation data.
