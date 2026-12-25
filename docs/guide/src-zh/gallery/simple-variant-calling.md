# 13 — 生殖系变异检测（简单链） {#13-germline-variant-calling-simple-chain}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/simple-variant-calling/)

逐样本的 GATK 生殖系分析链：FastQC + fastp 质控、带读组的 BWA-MEM2 比对、MarkDuplicates、BQSR 和 HaplotypeCaller GVCF。它是 [WGS 生殖系变异检测](wgs-germline.md) 的简化版本，后者还包含联合检测、VQSR 和注释。

## 演示内容 {#what-it-demonstrates}

- 使用 `printf '@RG\tID:%s\tSM:%s\tPL:ILLUMINA'` 构建的读组字符串会渲染出真正的 TAB 分隔符
- 每个阶段都声明自己的环境（质控工具使用 conda，GATK 使用 singularity）
- 逐规则混合使用不同环境后端是一等公民支持的能力

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    F[fastp] --> A[bwa_align]
    A --> MD[mark_duplicates]
    MD --> BR[base_recalibrator]
    MD --> AB[apply_bqsr]
    BR --> AB
    AB --> HC[haplotype_caller]
    Q[fastqc]
```

三个样本（`NA12878`、`NA12891`、`NA12892`）将每条规则展开为三个并行实例。主干是一条严格的六阶段链，终止于 HaplotypeCaller；`apply_bqsr` 同时需要去重后的 BAM（`mark_duplicates`）和重校准表（`base_recalibrator`），因此 `mark_duplicates` 有两条出边。`fastqc` 是独立质控规则，读取原始 reads，且没有下游使用方 —— 它独立于该链运行。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/13_simple_variant_calling.oxoflow
--8<-- "examples/gallery/13_simple_variant_calling.oxoflow"
```

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/13_simple_variant_calling.oxoflow
✓ examples/gallery/13_simple_variant_calling.oxoflow — 7 rules, 6 dependencies

  ⚠ Warning: The following input files do not exist:
    - raw/NA12878_R1.fastq.gz
    - raw/NA12878_R2.fastq.gz
    ...
```

关键在于 `✓` 那一行 —— validate 以 0 退出，工作流结构正确；在数据准备好之前，出现输入缺失警告是预期行为（[详情](index.md#reading-the-example-output)）。

### 试运行 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/13_simple_variant_calling.oxoflow
Plan: would run: 21 | skip: 0 | completed: 0 (DAG size: 21)
Sample readiness: 0/3 complete, 3 waiting
    ⏳ NA12878 (missing: raw/NA12878_R1.fastq.gz +1 more)
    ⏳ NA12891 (missing: raw/NA12891_R1.fastq.gz +1 more)
    ⏳ NA12892 (missing: raw/NA12892_R1.fastq.gz +1 more)
  ...

1. fastp_samples_NA12878  [run: never completed]
     threads=8
     env=conda
     ...
7. bwa_align_samples_NA12878  [run: never completed]
     threads=16
     env=conda
     ...
10. mark_duplicates_samples_NA12878  [run: never completed]
     env=singularity

Summary: 21 rules, total 126 threads declared, max 16 threads/rule
         21 rules with memory requirements
         1 sample group, 0 pairs

To execute:  oxo-flow run examples/gallery/13_simple_variant_calling.oxoflow -j 2
```

7 条模板规则展开为 21 个任务（7 条规则 × 3 个样本）；实例名称添加 `_samples_<sample>` 后缀。试运行输出可直接看到环境组合：质控和比对阶段报告 `env=conda`，而从 `mark_duplicates` 开始，所有 GATK 阶段都报告 `env=singularity`（`docker://broadinstitute/gatk:4.5.0.0`）。BQSR 拆分为两条规则 —— `base_recalibrator` 生成重校准表，`apply_bqsr` 将其与去重后的 BAM 一起作为输入。

### DAG 结构 {#dag-structure}

```bash
$ oxo-flow graph examples/gallery/13_simple_variant_calling.oxoflow
Workflow DAG: 7 rules, 6 dependencies
Depth: 6, Width: 2, Critical path: 6 steps

Critical path: fastp → bwa_align → mark_duplicates → base_recalibrator → apply_bqsr → haplotype_caller
```

`graph` 展示的是模板 DAG（展开前 —— 参见[画廊索引](index.md#quick-start)中的说明）。`apply_bqsr` 同时依赖 `base_recalibrator`（重校准表）和 `mark_duplicates`（去重 BAM）。

## 预期输出 {#expected-outputs}

| 路径 | 生产者 |
|------|----------|
| `qc/{sample}_R1_fastqc.html`, `qc/{sample}_R2_fastqc.html` | `fastqc` |
| `trimmed/{sample}_R1.fastq.gz`, `trimmed/{sample}_R2.fastq.gz`, `qc/{sample}_fastp.json` | `fastp` |
| `aligned/{sample}.sorted.bam` | `bwa_align` |
| `dedup/{sample}.dedup.bam`, `dedup/{sample}.metrics.txt` | `mark_duplicates` |
| `recal/{sample}.recal_data.table` | `base_recalibrator` |
| `recal/{sample}.recal.bam` | `apply_bqsr` |
| `variants/{sample}.g.vcf.gz` | `haplotype_caller` |

## 接下来？ {#whats-next}

- 完整流程：[WGS 生殖系变异检测](wgs-germline.md) —— 在此链基础上增加队列联合基因分型、VQSR 和 VEP 注释。
- 字段参考：[规则](../reference/workflow-format.md#rules-rule-definitions) —— `environment` 后端和逐规则资源。

!!! note "输入数据和环境"

    `/data/references/...` 和 `raw/` 是占位符；参见[阅读示例输出](index.md#reading-the-example-output)。
