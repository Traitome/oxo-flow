# 12 — 使用样本组进行队列分析 {#12-cohort-analysis-with-sample-groups}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/cohort-analysis/)

一项群体规模研究：多个 `[[sample_groups]]` 展开逐样本实例，收集逐样本 GVCF 并将整个队列联合基因分型，再由一个 MultiQC 聚合步骤消耗整个队列的质控目录。

## 演示内容 {#what-it-demonstrates}

- `{sample}` 规则跨所有组（此处为病例/对照）逐样本展开一次
- 队列级联合基因分型：`combine_gvcfs` 通过 `expand_inputs`（`config.samples_list`）收集每个逐样本 GVCF，`genotype_gvcfs` 一次性调用整个队列
- 聚合规则没有通配符输入 → 恰好一个实例；`depends_on` 使其排在所引用规则的每个逐样本实例之后（模板名称会展开为其所有实例；multiqc 规则消耗质控目录本身，边推断将其连接到所有向该目录写入的生产者）
- 逐规则 conda 环境隔离工具版本（fastp / bwa-mem2+samtools / gatk / multiqc）

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    F[fastp] --> B[bwa_mem2]
    B --> M[markdup]
    M --> H[haplotype_caller]
    M --> Q[multiqc]
    F --> Q
    H --> C[combine_gvcfs]
    H --> G[genotype_gvcfs]
    C --> G
```

每个带 `{sample}` 占位符的规则都逐样本扇出（此处为 5 个实例：2 个 CASE + 3 个 CTRL），随后分析链收窄：`combine_gvcfs` 将逐样本 GVCF 收集为一个队列 GVCF，联合基因分型生成队列调用集，`multiqc` 以单个实例聚合质控目录。本图是模板 DAG（`oxo-flow graph`）；`multiqc` 同时依赖 `fastp` 和 `markdup`（由 `depends_on` 声明，且其 `qc/` 目录输入也会连接每个向 `qc/` 写入的规则），而 `haplotype_caller → genotype_gvcfs` 是仅存在于模板图中的边 —— 详见 [DAG 结构](#dag-structure)。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/12_cohort_analysis.oxoflow
--8<-- "examples/gallery/12_cohort_analysis.oxoflow"
```

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/12_cohort_analysis.oxoflow
✓ examples/gallery/12_cohort_analysis.oxoflow — 7 rules, 8 dependencies

  ⚠ Warning: The following input files do not exist:
    - qc/
    - raw/CTRL_001_R1.fq.gz
    ...
```

关键在于 `✓` 那一行 —— validate 以 0 退出，工作流结构正确；在数据准备好之前，出现输入缺失警告是预期行为（[详情](index.md#reading-the-example-output)）。

### 试运行 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/12_cohort_analysis.oxoflow
Plan: would run: 23 | skip: 0 | completed: 0 (DAG size: 23)
Sample readiness: 0/5 complete, 5 waiting
    ⏳ CTRL_001 (missing: raw/CTRL_001_R1.fq.gz +1 more)
    ⏳ CTRL_002 (missing: raw/CTRL_002_R1.fq.gz +1 more)
    ⏳ CTRL_003 (missing: raw/CTRL_003_R1.fq.gz +1 more)
    ⏳ CASE_001 (missing: raw/CASE_001_R1.fq.gz +1 more)
    ⏳ CASE_002 (missing: raw/CASE_002_R1.fq.gz +1 more)
    ⚠ workflow-level inputs missing (block every sample): qc/
  ...

22. combine_gvcfs  [run: never completed]
     outputs: ["gvcf/cohort.g.vcf.gz"]
     command: gatk CombineGVCFs -R /data/references/GRCh38/genome.fa $(for f in gvcf/CASE_001.g.vcf.gz gvcf/CASE_002.g.vcf.gz gvcf/CTRL_001.g.vcf.gz gvcf/CTRL_002.g.vcf.gz gvcf/CTRL_003.g.vcf.gz; do echo "-V $f "; done) -O gvcf/cohort.g.vcf.gz

23. genotype_gvcfs  [run: never completed]
     outputs: ["variants/cohort.genotyped.vcf.gz"]

Summary: 23 rules, total 110 threads declared, max 8 threads/rule
         23 rules with memory requirements
         2 sample groups, 0 pairs

To execute:  oxo-flow run examples/gallery/12_cohort_analysis.oxoflow -j 2
```

7 条模板规则展开为 23 个具体任务：5 个样本 × 4 条逐样本规则（`fastp` + `bwa_mem2` + `markdup` + `haplotype_caller`）= 20，再加上 3 条单实例规则。实例名称同时携带组角色和样本 —— 如 `fastp_case_CASE_001`、`fastp_control_CTRL_003`；`combine_gvcfs` 的命令显示 `expand_inputs` 按排序注入了全部五个 GVCF。`Sample readiness` 块是队列级视图：每个样本等待自己的原始输入，而工作流级 `qc/` 输入会阻塞所有样本。

### DAG 结构 {#dag-structure}

```bash
$ oxo-flow graph examples/gallery/12_cohort_analysis.oxoflow
Workflow DAG: 7 rules, 8 dependencies
Depth: 6, Width: 2, Critical path: 6 steps

Critical path: fastp → bwa_mem2 → markdup → haplotype_caller → combine_gvcfs → genotype_gvcfs
```

`graph` 展示的是模板 DAG（展开前 —— 参见[画廊索引](index.md#quick-start)中的说明）：一条深度为 6 的线性主干 `fastp → bwa_mem2 → markdup → haplotype_caller → combine_gvcfs → genotype_gvcfs`，`multiqc` 同时依赖 `fastp` 和 `markdup`（`qc/` 目录输入连接每个向 `qc/` 写入的生产者，`depends_on` 又显式列出了这两条规则）。

模板图中还包含 `haplotype_caller → genotype_gvcfs`：`genotype_gvcfs` 读取具体路径 `gvcf/cohort.g.vcf.gz`，模板级推断会用尽力而为的正则匹配将其与逐样本输出模板 `gvcf/{sample}.g.vcf.gz` 对照。逐样本展开后，队列 GVCF 由 `combine_gvcfs` 产出，`genotype_gvcfs` 仅依赖 `combine_gvcfs`（`oxo-flow graph --expanded` 显示的是该运行时 DAG）。

## 预期输出 {#expected-outputs}

| 路径 | 生产者 |
|------|----------|
| `trimmed/{sample}_R1.fq.gz`, `trimmed/{sample}_R2.fq.gz`, `qc/{sample}_fastp.json` | `fastp` |
| `aligned/{sample}.sorted.bam` | `bwa_mem2` |
| `dedup/{sample}.dedup.bam`, `qc/{sample}.markdup_metrics.txt` | `markdup` |
| `gvcf/{sample}.g.vcf.gz` | `haplotype_caller` |
| `gvcf/cohort.g.vcf.gz` | `combine_gvcfs`（汇集所有样本的扇入） |
| `variants/cohort.genotyped.vcf.gz` | `genotype_gvcfs` |
| `reports/multiqc_report.html` | `multiqc` |

## 接下来？ {#whats-next}

- 操作指南：[队列样本组](../how-to/cohort-sample-groups.md) —— 声明 `[[sample_groups]]` 并控制展开。
- 字段参考：[`sample_groups` —— 多样本队列](../reference/workflow-format.md#sample_groups-multi-sample-cohorts)。

!!! note "输入数据和环境"

    `/data/references/...` 和 `raw/` 是占位符；参见[阅读示例输出](index.md#reading-the-example-output)。
