# Variant Calling Pipeline

This tutorial builds a complete **paired somatic variant calling** pipeline using oxo-flow — from raw FASTQ files to filtered VCF output. It demonstrates multi-environment workflows, tumor-normal pairing, resource scheduling, and real-world bioinformatics patterns.

---

## Overview

The pipeline follows the GATK best-practices workflow for paired tumor-normal calling:

```mermaid
graph TD
    A["trim_reads (fastp, tumor + normal)"] --> B["align (bwa mem + samtools sort/index)"]
    B --> C["mark_duplicates (GATK MarkDuplicates)"]
    C --> D["base_recalibration (GATK BaseRecalibrator)"]
    C --> E["apply_bqsr (GATK ApplyBQSR)"]
    D --> E
    E --> F["mutect2 (GATK Mutect2, paired tumor-normal)"]
    F --> G["filter_variants (GATK FilterMutectCalls)"]
```

Each node is one `[[rules]]` entry of the workflow below, with the tool it runs. Every rule is defined once and `[[pairs]]` expands it per pair (2 pairs → 14 instances). Each instance handles **both** samples of its pair: the pre-processing rules run on the tumor and the normal within one shell, `align` pipes `bwa mem` into `samtools sort` and indexes the BAM, and BQSR is split across two rules — `apply_bqsr` depends on both `mark_duplicates` (deduplicated BAM) and `base_recalibration` (recalibration tables).

---

## Project setup

```bash
oxo-flow init variant-calling
cd variant-calling
```

The pipeline also expects paired tumor-normal FASTQ files that you provide
yourself — place them under `raw/` (e.g. `raw/TUMOR_01_R1.fastq.gz`) with
sample names matching the `[[pairs]]` entries below.

---

## Prepare the reference

!!! warning "Reference data is not provided by this tutorial"

    The paths in the workflow below (`/data/references/hg38/…`) are
    placeholders for **user-supplied** inputs — nothing ships with this
    tutorial. Point each `[config]` entry at your own copies and download
    them once:

    - **Reference FASTA** (`hg38.fa`): GRCh38/hg38 primary assembly from
      [UCSC](https://hgdownload.soe.ucsc.edu/downloads.html),
      [GENCODE](https://www.gencodegenes.org/), or
      [ENA](https://www.ebi.ac.uk/ena). Generate the GATK-required indexes
      next to it (`.fai` and `.dict`) — see below.
    - **dbSNP VCF** (`dbsnp_146.hg38.vcf.gz`): download from
      [NCBI dbSNP](https://www.ncbi.nlm.nih.gov/snp/) (build 146 for hg38).
    - **Mills indel VCF** (`Mills_and_1000G_gold_standard.indels.hg38.vcf.gz`):
      available from the [GATK resource bundle](https://gatk.broadinstitute.org/hc/en-us/articles/360035890811) or
      the [1000 Genomes FTP](https://ftp.1000genomes.ebi.ac.uk/).
    - **Germline resource / panel of normals** (`af-only-gnomad.hg38.vcf.gz`,
      `1000g_pon.hg38.vcf.gz`): gnomAD allele-frequency resource and a PoN
      built from your own cohort of normals (the 1000G PoN is a common
      starting point). The PoN is optional — drop the
      `--panel-of-normals` flag and the `panel_of_normals` config entry if
      you don't have one.

    Substitute these paths throughout with wherever your data actually
    lives — the tutorial only assumes the files exist and are indexed.

GATK tools require an **indexed reference**: a `.fai` FASTA index and a sequence dictionary `.dict` sitting next to the FASTA. `bwa` runs happily without them, but the first GATK rule fails with:

```
A USER ERROR has occurred: Fasta dict file file:///data/references/hg38/hg38.dict does not exist.
```

Prepare both once, next to the FASTA that `{config.reference}` points at:

```bash
cd /data/references/hg38   # ← wherever your reference FASTA lives
samtools faidx hg38.fa
samtools dict hg38.fa > hg38.dict          # or: gatk CreateSequenceDictionary -R hg38.fa -O hg38.dict
```

The known-sites VCFs (`dbsnp`, `Mills`, `gnomad`, `panel-of-normals`) should each ship with a `.tbi` index — the standard downloads from the GATK resource bundle do; if yours lacks one, create it with `tabix -p vcf <file>`.

---

## Environment files

Create separate environments for different toolsets:

```yaml
# envs/alignment.yaml
name: alignment
channels:
  - bioconda
  - conda-forge
dependencies:
  - bwa=0.7.19
  - samtools=1.24
  - fastp=1.3.6
```

```yaml
# envs/gatk.yaml
name: gatk
channels:
  - bioconda
  - conda-forge
dependencies:
  - gatk4=4.6.2.0
```

---

## Workflow definition

```toml
[workflow]
name = "variant-calling"
version = "1.0.0"
description = "Paired somatic variant calling pipeline (tumor-normal)"

[config]
reference = "/data/references/hg38/hg38.fa"
known_sites = "/data/references/hg38/dbsnp_146.hg38.vcf.gz"
known_indels = "/data/references/hg38/Mills_and_1000G_gold_standard.indels.hg38.vcf.gz"
germline_resource = "/data/references/hg38/af-only-gnomad.hg38.vcf.gz"
panel_of_normals = "/data/references/hg38/1000g_pon.hg38.vcf.gz"
results = "results"

[defaults]
threads = 4
memory = "8G"

[[pairs]]
pair_id = "P001"
experiment = "TUMOR_01"
control = "NORMAL_01"

[[pairs]]
pair_id = "P002"
experiment = "TUMOR_02"
control = "NORMAL_02"

[[rules]]
name = "trim_reads"
input = [
    "raw/{experiment}_R1.fastq.gz", "raw/{experiment}_R2.fastq.gz",
    "raw/{control}_R1.fastq.gz", "raw/{control}_R2.fastq.gz"
]
output = [
    "{config.results}/trimmed/{experiment}_R1.fastq.gz", "{config.results}/trimmed/{experiment}_R2.fastq.gz",
    "{config.results}/trimmed/{control}_R1.fastq.gz", "{config.results}/trimmed/{control}_R2.fastq.gz"
]
environment = { conda = "envs/alignment.yaml" }
shell = """
fastp --in1 raw/{experiment}_R1.fastq.gz --in2 raw/{experiment}_R2.fastq.gz --out1 {config.results}/trimmed/{experiment}_R1.fastq.gz --out2 {config.results}/trimmed/{experiment}_R2.fastq.gz --thread {threads}
fastp --in1 raw/{control}_R1.fastq.gz --in2 raw/{control}_R2.fastq.gz --out1 {config.results}/trimmed/{control}_R1.fastq.gz --out2 {config.results}/trimmed/{control}_R2.fastq.gz --thread {threads}
"""

[[rules]]
name = "align"
# -R adds read-group tags (required by GATK downstream); \\t stays a literal backslash-t so bwa can split it into header fields
input = [
    "{config.results}/trimmed/{experiment}_R1.fastq.gz", "{config.results}/trimmed/{experiment}_R2.fastq.gz",
    "{config.results}/trimmed/{control}_R1.fastq.gz", "{config.results}/trimmed/{control}_R2.fastq.gz"
]
output = [
    "{config.results}/aligned/{experiment}.bam",
    "{config.results}/aligned/{control}.bam"
]
environment = { conda = "envs/alignment.yaml" }
shell = """
bwa mem -t {threads} -R "@RG\\tID:{experiment}\\tSM:{experiment}\\tLB:lib_{experiment}\\tPL:ILLUMINA" {config.reference} {config.results}/trimmed/{experiment}_R1.fastq.gz {config.results}/trimmed/{experiment}_R2.fastq.gz | samtools sort -@ {threads} -o {config.results}/aligned/{experiment}.bam
samtools index {config.results}/aligned/{experiment}.bam
bwa mem -t {threads} -R "@RG\\tID:{control}\\tSM:{control}\\tLB:lib_{control}\\tPL:ILLUMINA" {config.reference} {config.results}/trimmed/{control}_R1.fastq.gz {config.results}/trimmed/{control}_R2.fastq.gz | samtools sort -@ {threads} -o {config.results}/aligned/{control}.bam
samtools index {config.results}/aligned/{control}.bam
"""
[rules.resources]
threads = 16
memory = "32G"

[[rules]]
name = "mark_duplicates"
input = ["{config.results}/aligned/{experiment}.bam", "{config.results}/aligned/{control}.bam"]
output = [
    "{config.results}/dedup/{experiment}.dedup.bam", "{config.results}/dedup/{experiment}.metrics.txt",
    "{config.results}/dedup/{control}.dedup.bam", "{config.results}/dedup/{control}.metrics.txt"
]
environment = { conda = "envs/gatk.yaml" }
shell = """
gatk MarkDuplicates -I {config.results}/aligned/{experiment}.bam -O {config.results}/dedup/{experiment}.dedup.bam -M {config.results}/dedup/{experiment}.metrics.txt --CREATE_INDEX true
gatk MarkDuplicates -I {config.results}/aligned/{control}.bam -O {config.results}/dedup/{control}.dedup.bam -M {config.results}/dedup/{control}.metrics.txt --CREATE_INDEX true
"""

[[rules]]
name = "base_recalibration"
input = ["{config.results}/dedup/{experiment}.dedup.bam", "{config.results}/dedup/{control}.dedup.bam"]
output = ["{config.results}/recal/{experiment}.recal.table", "{config.results}/recal/{control}.recal.table"]
environment = { conda = "envs/gatk.yaml" }
shell = """
gatk BaseRecalibrator -I {config.results}/dedup/{experiment}.dedup.bam -R {config.reference} --known-sites {config.known_sites} --known-sites {config.known_indels} -O {config.results}/recal/{experiment}.recal.table
gatk BaseRecalibrator -I {config.results}/dedup/{control}.dedup.bam -R {config.reference} --known-sites {config.known_sites} --known-sites {config.known_indels} -O {config.results}/recal/{control}.recal.table
"""

[[rules]]
name = "apply_bqsr"
input = [
    "{config.results}/dedup/{experiment}.dedup.bam", "{config.results}/recal/{experiment}.recal.table",
    "{config.results}/dedup/{control}.dedup.bam", "{config.results}/recal/{control}.recal.table"
]
output = ["{config.results}/recal/{experiment}.recal.bam", "{config.results}/recal/{control}.recal.bam"]
environment = { conda = "envs/gatk.yaml" }
shell = """
gatk ApplyBQSR -I {config.results}/dedup/{experiment}.dedup.bam -R {config.reference} --bqsr-recal-file {config.results}/recal/{experiment}.recal.table -O {config.results}/recal/{experiment}.recal.bam
gatk ApplyBQSR -I {config.results}/dedup/{control}.dedup.bam -R {config.reference} --bqsr-recal-file {config.results}/recal/{control}.recal.table -O {config.results}/recal/{control}.recal.bam
"""

[[rules]]
name = "mutect2"
input = ["{config.results}/recal/{experiment}.recal.bam", "{config.results}/recal/{control}.recal.bam"]
output = ["{config.results}/variants/{pair_id}.vcf.gz", "{config.results}/variants/{pair_id}.vcf.gz.tbi"]
environment = { conda = "envs/gatk.yaml" }
shell = """
gatk Mutect2 \
  -R {config.reference} \
  -I {config.results}/recal/{experiment}.recal.bam \
  -I {config.results}/recal/{control}.recal.bam \
  -normal {control} \
  --germline-resource {config.germline_resource} \
  --panel-of-normals {config.panel_of_normals} \
  --native-pair-hmm-threads {threads} \
  -O {config.results}/variants/{pair_id}.vcf.gz
"""

[[rules]]
name = "filter_variants"
input = ["{config.results}/variants/{pair_id}.vcf.gz", "{config.results}/variants/{pair_id}.vcf.gz.tbi"]
output = ["{config.results}/filtered/{pair_id}.filtered.vcf.gz", "{config.results}/filtered/{pair_id}.filtered.vcf.gz.tbi"]
environment = { conda = "envs/gatk.yaml" }
shell = """
gatk FilterMutectCalls -R {config.reference} -V {config.results}/variants/{pair_id}.vcf.gz -O {config.results}/filtered/{pair_id}.filtered.vcf.gz
"""
```

---

## Running the pipeline

### Validate

```bash
oxo-flow validate variant-calling.oxoflow
# ✓ variant-calling.oxoflow — 7 rules, 7 dependencies
```

With 2 pairs, all 7 rules expand to 14 concrete rule instances — `trim_reads_P001`, `align_P001`, `mutect2_P001`, and so on. Each pre-processing rule handles both the tumor and the normal sample of one pair, keeping the DAG fully connected at expansion time.

### Preview

```bash
oxo-flow dry-run variant-calling.oxoflow
```

The dry-run lists all expanded rules and suggests a `-j` value evaluated per parallel wave — cores divided by the heaviest rule in that wave, capped by the wave's width — taking the widest wave as the suggestion.

### Execute

```bash
# Two pairs can run concurrently — one job stream per pair
oxo-flow run variant-calling.oxoflow -j 2 -r 1

# Keep going even if a job fails
oxo-flow run variant-calling.oxoflow -j 2 -k
```

The engine's resource pool schedules jobs so concurrent rules never oversubscribe the CPU — `align` (16 threads) will not run alongside other heavy rules on a 16-core machine.

### Generate a report

```bash
oxo-flow report variant-calling.oxoflow -f html -o report.html
```

---

## Key Patterns Demonstrated

| Pattern | Example |
|---|---|
| **Tumor-normal pairing** | `[[pairs]]` expands each rule per pair; Mutect2 runs in paired mode |
| **Multiple environments** | Different conda envs for alignment and GATK |
| **Resource scaling** | `align` overrides `[defaults]` with 16 threads / 32G; all other rules inherit 4 threads / 8G |
| **Piped commands** | `bwa mem \| samtools sort` in the `align` rule |
| **Config variables** | `{config.reference}`, `{config.results}` used across all rules |
| **Side outputs declared** | Mutect2/FilterMutectCalls also emit a `.tbi` index — declare it so the engine tracks it for resume |
| **Linear dependency chain** | Each rule's output is the next rule's input |
| **Retry on failure** | `-r 1` flag retries failed jobs once |

---

## Next Steps

- [Environment Management](./environment-management.md) — docker, singularity, and mixed environments
- [Run on a Cluster](../how-to/run-on-cluster.md) — submit to SLURM, PBS, or SGE
