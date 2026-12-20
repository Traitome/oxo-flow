# 06 — RNA-seq 定量 {#06-rna-seq-quantification}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/rnaseq/)

从原始 FASTQ 到计数矩阵和质控报告，完整的 RNA-seq 基因表达定量流程。此工作流遵循整体 RNA-seq 分析的既定最佳实践。

!!! info "涵盖的概念"

    - 真实转录组分析流程
    - STAR 比对、featureCounts 定量、MultiQC 报告
    - 具有分支依赖的复杂 DAG
    - 用于自动质控汇总的报告配置

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    A[fastp_trim] --> B[star_align]
    B --> C[index_bam]
    B --> D[featurecounts]
    A --> E[multiqc]
    D --> E
```

**步骤：**

1. **fastp_trim** —— 去除接头并过滤质量
2. **star_align** —— 使用 STAR 进行剪接感知比对，比对到参考基因组
3. **index_bam** —— 为比对后的 BAM 建立索引，供下游工具使用
4. **featurecounts** —— 按基因统计 reads 数
5. **multiqc** —— 将质控指标（fastp JSON + featureCounts 汇总）汇总为一份交互式报告。它依赖其解析输出的规则，而不是所有上游规则。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/06_rnaseq_quantification.oxoflow
--8<-- "examples/gallery/06_rnaseq_quantification.oxoflow"
```

## 关键设计决策 {#key-design-decisions}

### 剪接感知比对 {#splice-aware-alignment}

RNA-seq reads 会跨越外显子-外显子连接点。STAR 的剪接感知比对能正确处理跨越内含子边界的 reads，这对准确的基因表达定量至关重要。

### 链特异性 {#strandedness}

`featureCounts -s 2` 标志指定按反向链计数，适用于最常见的建库方法（Illumina dUTP）。请根据你的建库方案调整。

### 质量阈值 {#quality-thresholds}

- **Phred ≥ 20**：仅保留准确率 ≥99% 的碱基
- **长度 ≥ 50**：丢弃剪切后短于 50 bp 的 reads，以确保可靠比对

### 样本展开与 `multiqc` 规则 {#sample-expansion-and-the-multiqc-rule}

样本展开由 `[[sample_groups]]` 驱动（参见[并行样本](parallel-samples.md)和[通配符参考](../reference/wildcards.md)）；对于 CSV 驱动的队列，请在 `[workflow]` 中使用 `sample_groups_file`，而不是内联列表。`multiqc` 规则的输入中没有 `{sample}`，并通过 `depends_on` 恰好运行一次，时间为向其 `qc/` 和 `counts/` 目录提供数据的所有按样本规则完成之后。

## 运行工作流 {#running-the-workflow}

### 运行 {#run}

样本来自工作流文件中的 `[[sample_groups]]` 块（修改列表以匹配你的数据，或在 CLI 中传入 `--samples`）。每个样本在 `raw/` 下需要一对 FASTQ，命名为 `{sample}_R1.fastq.gz` / `{sample}_R2.fastq.gz`。`[config]` 块将 `{config.gene_annotation}` 指向与你的基因组版本匹配的 GTF，将 `{config.reference_genome}` 指向参考 FASTA，将 `{config.star_index}` 指向 STAR 基因组索引目录（使用 `STAR --runMode genomeGenerate` 生成一次）。

```bash
oxo-flow run examples/gallery/06_rnaseq_quantification.oxoflow -j 2
```

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/06_rnaseq_quantification.oxoflow
✓ examples/gallery/06_rnaseq_quantification.oxoflow — 5 rules, 5 dependencies
```

### 资源摘要 {#resource-summary}

| 规则 | 线程数 | 内存 | 环境 |
|------|---------|--------|-------------|
| fastp_trim | 8 | 8G | conda |
| star_align | 16 | 32G | conda |
| index_bam | 4 | 8G | conda |
| featurecounts | 4 | 8G | conda |
| multiqc | 4 | 8G | conda |

## 接下来？ {#whats-next}

继续阅读[WGS 生殖系变异检测](wgs-germline.md)，了解完整的 GATK 最佳实践变异检测流程。
