# 07 — WGS 生殖系变异检测 {#07-wgs-germline-variant-calling}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/wgs-germline/)

遵循 GATK 最佳实践的完整全基因组测序（WGS）生殖系变异检测流水线：质控 → 比对 → 去重 → BQSR → 变异检测 → 联合基因分型 → VQSR → 注释。

!!! info "涵盖的概念"

    - GATK 最佳实践工作流
    - 具有分支 VQSR 路径的十二规则队列 DAG
    - 使用 CombineGVCFs 进行队列联合基因分型
    - 逐样本规则展开和 `expand_inputs` 扇入
    - 混合环境（conda、singularity）
    - 面向临床审阅的 VEP 变异注释
    - 带来源跟踪的报告配置

## 流程概览 {#pipeline-overview}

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

这是**模板 DAG** —— 即 `oxo-flow graph` 打印的未展开图（每个 `[[rules]]` 条目一个节点）。边来自输入/输出匹配、`combine_gvcfs` 的 `expand_inputs` 模式以及 `depends_on`；逐样本展开后的运行时 DAG 请运行 `oxo-flow graph --expanded` 或 `dry-run` 查看。有两点值得细读：

- `haplotype_caller` → `genotype_gvcfs` **只存在于模板图中**。`genotype_gvcfs` 读取具体路径 `variants/cohort.g.vcf.gz`，而模板级推断会用尽力而为的正则匹配，将具体输入与每个生产者的输出模板 `variants/{sample}.g.vcf.gz` 对照，因此把它直接连到逐样本 caller。逐样本展开后，队列 GVCF 由 `combine_gvcfs` 产出，`genotype_gvcfs` 仅依赖 `combine_gvcfs`。
- `apply_vqsr_snps` → `vqsr_indels` 和 `apply_vqsr_snps` → `apply_vqsr_indels` 直接边同时存在：`vqsr_indels` 读取 SNP 过滤后的 VCF（`apply_vqsr_snps`），`apply_vqsr_indels` 则读取该 VCF 加上 `vqsr_indels` 构建的 INDEL 模型。

两种展开机制的区别见[扇出与扇入](../reference/wildcards.md#fan-out-vs-fan-in)。

**步骤：**

1. **fastp_qc** —— reads 质量控制与接头修剪
2. **bwa_mem2_align** —— 使用 BWA-MEM2 进行双端比对（比 BWA-MEM 更快）
3. **mark_duplicates** —— 使用 GATK MarkDuplicates 标记 PCR 和光学重复
4. **base_recalibration** —— 使用已知变异位点进行碱基质量分数重校准（BQSR）
5. **haplotype_caller** —— 以 GVCF 模式逐样本检测变异
6. **combine_gvcfs** —— 将逐样本 GVCF 合并为队列 GVCF
7. **genotype_gvcfs** —— 跨队列联合基因分型
8. **vqsr_snps** —— SNP 的变异质量分数重校准（VQSR）
9. **apply_vqsr_snps** —— 应用 VQSR 模型过滤队列 SNP
10. **vqsr_indels** —— INDEL 的变异质量分数重校准（VQSR）
11. **apply_vqsr_indels** —— 应用 VQSR 模型过滤队列 INDEL
12. **annotate_variants** —— 使用 Ensembl VEP 进行功能注释

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/07_wgs_germline.oxoflow
--8<-- "examples/gallery/07_wgs_germline.oxoflow"
```

!!! note "读组转义序列"
    此处 shell 使用 `printf '@RG\tID:...'` 构建读组 —— 注意 TOML 源码中只有一个 `\t`。在 `"""` TOML 字符串内，`\t` 转义会变成真正的 TAB 字符，因此 shell 的 `printf` 在格式字符串中接收到实际制表符，并原样输出。bwa-mem2 将带真实制表符的读组行写入 SAM 头，这正是其读组字段之间所需的分隔符。

!!! note "为什么使用 `input = []` + `expand_inputs`，而不是在 `input` 中使用 `{sample}`"
    `combine_gvcfs` 必须**运行一次**，输入列表包含所有逐样本 GVCF。`expand_inputs` 恰好做到这一点：引擎将注入的 `config.samples_list`（`"NA12878,NA12879,NA12880"`）拆分为三个值，分别替换进模式，并将三个路径追加到规则输入列表 —— 而规则本身仍是**一个任务**。

    如果改写为 `input = ["variants/{sample}.g.vcf.gz"]`，效果会相反：`{sample}` 会为每个样本克隆规则，生成三个单样本合并任务，并且都写入同一个输出文件。

    完整机制见[扇出与扇入](../reference/wildcards.md#fan-out-vs-fan-in)、[使用 `expand_inputs` 收集输入](../reference/wildcards.md#gathering-inputs-with-expand_inputs)和[字段参考](../reference/workflow-format.md#expand-inputs)。

!!! note "关于此工作流中的 `[report]`"
    示例文件的 `[report]` 部分（位于上方所含 TOML 的底部）充当引擎内建部分 ID 的白名单过滤器（`universal`、`execution-status`、`failure-diagnosis`、`ai-repair`、`clinical-compliance`、`workflow-info`、`commands`、`rule-captions`、`file-manifest`、`environment`、`metrics`、`aggregate-metrics`、`sample-matrix`、`provenance`、`task-summary`、`software-versions`）。此处六个名称均为内建生成器 ID —— 由此工作流生成的报告包含全部六个部分。输出格式本身由 CLI 的 `--format`/`-f` 选择。支持的界面见 [report
    命令](../commands/report.md)。

### 样本展开 {#sample-expansion}

`[[sample_groups]]` 表是队列的唯一事实来源：

- 路径中带 `{sample}` 的规则（fastp_qc 到 haplotype_caller）逐样本展开一次：`fastp_qc_cohort_NA12878`，依此类推。
- 引擎将所有样本来源合并到 `config.samples_list`（`"NA12878,NA12879,NA12880"`），`combine_gvcfs` 在 `expand_inputs` 中引用它以收集三个逐样本 GVCF —— 其他任何地方都不需要重复样本列表。

逐样本展开和 `expand_inputs` 的完整机制见[通配符参考](../reference/wildcards.md)。

## 临床考量 {#clinical-considerations}

### BQSR（碱基质量分数重校准） {#bqsr-base-quality-score-recalibration}

BQSR 纠正测序仪指定的碱基质量分数中的系统误差。它使用已知变异位点（dbSNP、Mills indel）区分真实变异与测序伪影。BQSR 可以改进适合队列的校准，但本示例不是经过验证的临床检测，也不确立临床准确性。

### GVCF 模式 {#gvcf-mode}

HaplotypeCaller 以 GVCF 模式（`-ERC GVCF`）运行，生成同时包含变异位点和参考置信位点信息的基因组 VCF。这使下游跨队列联合基因分型无需重新运行变异检测。

`combine_gvcfs` 规则将逐样本 GVCF 合并为单个队列 GVCF（`variants/cohort.g.vcf.gz`），`genotype_gvcfs` 一次性完成整个队列的联合基因分型。

### VQSR（变异质量分数重校准） {#vqsr-variant-quality-score-recalibration}

流水线演示 VQSR，而非固定硬过滤，适用于研究和临床审阅工作流：

1. **vqsr_snps** —— GATK VariantRecalibrator 根据注释特征（QD、MQ、MQRankSum、ReadPosRankSum、FS、SOR）构建重校准模型，使用 hapmap、omni 和 1000G 作为训练/真值资源，dbSNP 作为已知位点资源。
2. **apply_vqsr_snps** —— GATK ApplyVQSR 在 `--truth-sensitivity-filter-level 99.7` 下应用 SNP 模型，在保持高灵敏度的同时过滤假阳性。
3. **vqsr_indels** —— VariantRecalibrator 使用 Mills 金标准 indel 作为训练/真值资源，为 INDEL 构建重校准模型。
4. **apply_vqsr_indels** —— GATK ApplyVQSR 在 `--truth-sensitivity-filter-level 99.7` 下应用 INDEL 模型，生成最终过滤后的变异集。

VQSR 自适应建模变异质量分布，而不是应用固定阈值，因此通常比硬过滤保留更多真实变异。

!!! note "VQSR 假定较大的调用集"
    GATK 建议在约 30+ 样本的队列中使用 VQSR，以便有足够位点可靠训练模型。对于此处三个样本的小型队列，GATK 建议改用 VariantFiltration 硬过滤（例如 SNP 使用 `QD < 2.0`、`FS > 60.0`、`MQ < 40.0`）。示例保留 VQSR 以演示工具；请根据队列规模选择过滤策略。引擎的科学预检会自动标记：`oxo-flow dry-run` 会对小型队列 VQSR 运行发出 `SCI-VQSR-COHORT`，因此试验不会因科学原因在此步骤失败并浪费算力。

!!! note "GATK 会写入示例未声明的索引文件"
    GATK 步骤会在 VCF 输出旁生成 `.tbi`（和 `.idx`）伴随文件 —— `variants/cohort.genotyped.vcf.gz` 还会生成 `variants/cohort.genotyped.vcf.gz.tbi`。
    本示例的 `output` 列表只声明数据文件（变异检测教程为其 Mutect2 链声明了 `.tbi` 对应文件）。声明索引输出是可选的，但未声明的伴随文件会逃避新鲜度跟踪和 `oxo-flow clean`；当这些步骤的增量恢复很重要时，请声明它们。

!!! warning "实测：VariantRecalibrator 还需要注释具有*方差*，而不只是样本"
    即使训练资源就位，只要任何 `-an` 注释在调用集中具有**零方差**，VariantRecalibrator 就会硬失败：

    ```
    A USER ERROR has occurred: Bad input: Found annotations with zero
    variance. They must be excluded before proceeding.
    ```

    在实时测试数据上（3 个样本在迷你基因组上调用出 20 个变异），运行在此失败：每个变异的 MAPQ 均为 60，因此 `MQ` 的 `standard deviation = 0.00`，`MQRankSum` 的 `mean = 0.00` —— 六个 SNP 注释中有两个不携带信息。这不是迷你基因组伪影：任何狭窄靶区（小捕获区域、单外显子 panel）都可能产生注释恒定的调用集。遇到此问题时，要么移除有问题的注释（仅使用 `-an QD -an FS -an SOR`），要么将整条链切换为硬过滤（`gatk VariantFiltration`），后者本来就是文档推荐的小型调用集替代方案。

    队列规模并非唯一前提：VariantRecalibrator 还需要足够的*变异*来训练高斯混合模型。即使有 30+ 样本，队列规模运行若局限于小区间列表（或使用迷你基因组参考测试），仍可能使训练器缺乏数据 —— 此时硬过滤同样是正确的回退方案。INDEL 的类似硬过滤阈值为 `QD < 2.0`、`FS > 200.0`、`ReadPosRankSum < -20.0`。

## 运行工作流 {#running-the-workflow}

### 运行 {#run}

样本来自工作流文件中的 `[[sample_groups]]` 块（修改列表以匹配你的数据，或在 CLI 中传入 `--samples`）。每个样本在 `raw/` 下需要一对 FASTQ，命名为 `{sample}_R1.fastq.gz` / `{sample}_R2.fastq.gz`。

`[config]` 块指向七个 GRCh38 参考资源，运行前必须准备好（路径仅为示例，请按你的布局修改）：

| 配置键 | 使用者 | 典型资源 |
|------------|---------|------------------|
| `reference` | 所有 GATK 规则、bwa-mem2 | 参考 FASTA **以及** BWA-MEM2 索引、`.fai` 和 `.dict` |
| `known_sites` (dbSNP) | BQSR、VQSR 资源 | `dbsnp_146.hg38.vcf.gz`（带 `.tbi`） |
| `known_indels` | BQSR、INDEL VQSR 训练 | `Mills_and_1000G_gold_standard.indels.hg38.vcf.gz` |
| `intervals` | HaplotypeCaller `-L` | `wgs_calling_regions.hg38.interval_list` |
| `hapmap` | VQSR SNP 真值集 | `hapmap_3.3.hg38.vcf.gz` |
| `omni` | VQSR SNP 训练 | `1000G_omni2.5.hg38.vcf.gz` |
| `thousand_g` | VQSR SNP 训练、BQSR | `1000G_phase1.snps.high_confidence.hg38.vcf.gz` |

VEP 步骤使用 `--offline --cache` 运行，需要 GRCh38 的本地 VEP 缓存（使用 `vep_install -a cache -s homo_sapiens_merged_vep_110_GRCh38` 安装一次，或使用与 VEP 版本匹配的安装器 —— conda 环境固定 `ensembl-vep=110.1`）。

```bash
oxo-flow run examples/gallery/07_wgs_germline.oxoflow -j 2
```

!!! warning "小型队列会在 VQSR 停止"
    默认三样本队列的 `vqsr_snps` 和 `vqsr_indels` 都会因科学原因失败（VariantRecalibrator 需要约 30+ 样本来训练）。`oxo-flow dry-run` 会通过 `SCI-VQSR-COHORT` 提前标记 —— 对于小型试验，可以使用 `-t annotate_variants` 式任务选择在 VQSR 前停止，或切换为硬过滤（参见上方说明）。

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/07_wgs_germline.oxoflow
✓ examples/gallery/07_wgs_germline.oxoflow — 12 rules, 14 dependencies
```

### 资源摘要 {#resource-summary}

| 规则 | 线程数 | 内存 | 环境 |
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

## 接下来？ {#whats-next}

继续阅读[多组学整合](multiomics.md)，了解结合 WGS、RNA-seq 和甲基化数据的复杂流水线。
