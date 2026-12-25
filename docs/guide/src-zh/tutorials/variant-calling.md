# 变异检测流水线 {#variant-calling-pipeline}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/tutorials/variant-calling/)

本教程使用 oxo-flow 构建完整的**配对体细胞变异检测**流水线 —— 从原始 FASTQ 到过滤后的 VCF 输出。它演示多环境工作流、肿瘤-正常配对、资源调度，以及贴近真实项目的生物信息学模式。

---

## 概览 {#overview}

流水线遵循 GATK 配对肿瘤-正常检测的最佳实践：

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

每个节点都是下方工作流中的一个 `[[rules]]` 条目及其运行的工具。每条规则只定义一次，由 `[[pairs]]` 按配对展开（2 对 → 14 个实例）。每个实例处理所属配对的**肿瘤和正常**两个样本：预处理规则在同一个 shell 中分别处理肿瘤与正常，`align` 将 `bwa mem` 管道到 `samtools sort` 并建立索引，BQSR 拆分为两条规则 —— `apply_bqsr` 同时依赖 `mark_duplicates`（去重后的 BAM）与 `base_recalibration`（重校准表）。

---

## 项目设置 {#project-setup}

```bash
oxo-flow init variant-calling
cd variant-calling
```

流水线还需要你自行提供的配对肿瘤-正常 FASTQ 文件 —— 放在 `raw/` 下（例如 `raw/TUMOR_01_R1.fastq.gz`），样本名称与下方 `[[pairs]]` 条目匹配。

---

## 准备参考序列 {#prepare-the-reference}

!!! warning "本教程不提供参考数据"

    下方工作流中的路径（`/data/references/hg38/…`）是**用户提供**输入的占位符 —— 本教程不随附任何文件。将每个 `[config]` 条目指向你自己的副本，并下载一次：

    - **参考 FASTA**（`hg38.fa`）：来自 [UCSC](https://hgdownload.soe.ucsc.edu/downloads.html)、[GENCODE](https://www.gencodegenes.org/) 或 [ENA](https://www.ebi.ac.uk/ena) 的 GRCh38/hg38 主组装。在旁边生成 GATK 所需索引（`.fai` 和 `.dict`）—— 见下文。
    - **dbSNP VCF**（`dbsnp_146.hg38.vcf.gz`）：从 [NCBI dbSNP](https://www.ncbi.nlm.nih.gov/snp/) 下载（hg38 使用 build 146）。
    - **Mills indel VCF**（`Mills_and_1000G_gold_standard.indels.hg38.vcf.gz`）：来自 [GATK 资源包](https://gatk.broadinstitute.org/hc/en-us/articles/360035890811)或 [1000 Genomes FTP](https://ftp.1000genomes.ebi.ac.uk/)。
    - **生殖系资源 / 正常样本 panel**（`af-only-gnomad.hg38.vcf.gz`、`1000g_pon.hg38.vcf.gz`）：gnomAD 等位基因频率资源，以及由你自己的正常样本队列构建的 PoN（1000G PoN 是常用起点）。PoN 可选 —— 如果没有，移除 `--panel-of-normals` 标志和 `panel_of_normals` 配置项。

    将这些路径全部替换为数据实际位置 —— 本教程只假定文件存在且已建立索引。

GATK 工具要求**已索引参考序列**：FASTA 旁边需有 `.fai` FASTA 索引和序列字典 `.dict`。`bwa` 没有它们也能运行，但第一条 GATK 规则会失败：

```
A USER ERROR has occurred: Fasta dict file file:///data/references/hg38/hg38.dict does not exist.
```

在 `{config.reference}` 指向的 FASTA 旁一次性准备好两者：

```bash
cd /data/references/hg38   # ← wherever your reference FASTA lives
samtools faidx hg38.fa
samtools dict hg38.fa > hg38.dict          # or: gatk CreateSequenceDictionary -R hg38.fa -O hg38.dict
```

已知位点 VCF（`dbsnp`、`Mills`、`gnomad`、`panel-of-normals`）应各自附带 `.tbi` 索引 —— GATK 资源包标准下载包含；如果缺失，使用 `tabix -p vcf <file>` 创建。

---

## 环境文件 {#environment-files}

为不同工具集创建独立环境：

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

## 工作流定义 {#workflow-definition}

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

## 运行流水线 {#running-the-pipeline}

### 验证 {#validate}

```bash
oxo-flow validate variant-calling.oxoflow
# ✓ variant-calling.oxoflow — 7 rules, 7 dependencies
```

对于 2 对样本，全部 7 条规则会展开为 14 个具体规则实例 —— `trim_reads_P001`、`align_P001`、`mutect2_P001` 等。每条预处理规则都处理一对样本中的肿瘤和正常样本，使 DAG 在展开后保持完整连接。

### 预览 {#preview}

```bash
oxo-flow dry-run variant-calling.oxoflow
```

试运行会列出所有展开后的规则，并按每个并行波次建议 `-j` 值。计算方式是：用可用核数除以该波次中最重规则的线程需求，再结合波次宽度限制，最终采用最宽波次的建议值。

### 执行 {#execute}

```bash
# Two pairs can run concurrently — one job stream per pair
oxo-flow run variant-calling.oxoflow -j 2 -r 1

# Keep going even if a job fails
oxo-flow run variant-calling.oxoflow -j 2 -k
```

引擎通过资源池调度作业，确保并发规则不会让 CPU 超额订阅。在 16 核机器上，`align`（16 线程）不会与其他重规则同时运行。

### 生成报告 {#generate-a-report}

```bash
oxo-flow report variant-calling.oxoflow -f html -o report.html
```

---

## 演示的关键模式 {#key-patterns-demonstrated}

| 模式 | 示例 |
|---|---|
| **肿瘤-正常配对** | `[[pairs]]` 逐对展开每条规则；Mutect2 以配对模式运行 |
| **多环境** | 比对和 GATK 使用不同 conda 环境 |
| **资源扩展** | `align` 覆盖 `[defaults]`，使用 16 线程 / 32G；其他规则继承 4 线程 / 8G |
| **管道命令** | `align` 规则中的 `bwa mem \| samtools sort` |
| **配置变量** | 所有规则使用 `{config.reference}`、`{config.results}` |
| **声明伴随输出** | Mutect2/FilterMutectCalls 还生成 `.tbi` 索引 —— 声明它以便引擎跟踪恢复 |
| **线性依赖链** | 每条规则的输出是下一条规则的输入 |
| **失败重试** | `-r 1` 标志将失败作业重试一次 |

---

## 下一步 {#next-steps}

- [环境管理](./environment-management.md) —— docker、singularity 和混合环境
- [在集群上运行](../how-to/run-on-cluster.md) —— 提交到 SLURM、PBS 或 SGE
