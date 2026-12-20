# 14 — 配对实验-对照（单对） {#14-paired-experiment-control-single-pair}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/paired-experiment-control/)

对一个肿瘤/对照配对进行体细胞变异检测，样本名称硬编码 —— 这是 [配对实验-对照（多对）](paired-experiment-control-pairs.md) 中 [[pairs]] 驱动模式的可读版本。

## 演示内容 {#what-it-demonstrates}

- 肿瘤和对照通过相同的质控 → 比对 → 去重 → BQSR 阶段，在并行分支中处理
- Mutect2 的 `-normal CTRL_01` 通过比对阶段设置的读组 SM 标签解析
- BQSR 表及其应用在一条规则中完成（中间表保留在 shell 内部）

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    FE[fastp_experiment] --> BE[bwa_mem2_experiment]
    FC[fastp_control] --> BC[bwa_mem2_control]
    BE --> ME[markdup_experiment]
    BC --> MC[markdup_control]
    ME --> RE[bqsr_experiment]
    MC --> RC[bqsr_control]
    RC --> H[haplotype_caller]
    RC --> MU[mutect2]
    RE --> MU
    MU --> FM[filter_mutect_calls]
    FM --> AV[annotate_variants]
    AV --> CR[clinical_report]
```

两个镜像分支分别对肿瘤（`EXP_01`）和对照（`CTRL_01`）执行质控、比对、去重和 BQSR。它们在 `mutect2` 汇合，该规则接收两个重校准后的 BAM 作为输入；随后体细胞分析链依次执行过滤、注释并生成临床报告。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/14_paired_experiment_control.oxoflow
--8<-- "examples/gallery/14_paired_experiment_control.oxoflow"
```

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/14_paired_experiment_control.oxoflow
✓ examples/gallery/14_paired_experiment_control.oxoflow — 13 rules, 12 dependencies

  ⚠ Warning: The following input files do not exist:
    - raw/EXP_01_R1.fq.gz
    - raw/EXP_01_R2.fq.gz
    - raw/CTRL_01_R1.fq.gz
    - raw/CTRL_01_R2.fq.gz
```

关键在于 `✓` 那一行 —— validate 以 0 退出，工作流结构正确；在数据准备好之前，出现输入缺失警告是预期行为（[详情](index.md#reading-the-example-output)）。

### 试运行 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/14_paired_experiment_control.oxoflow
Plan: would run: 13 | skip: 0 | completed: 0 (DAG size: 13)
  ...

10. mutect2  [run: never completed]
     outputs: ["variants/EXP_01.mutect2.vcf.gz"]
     command: gatk Mutect2 ... -I recal/EXP_01.recal.bam -I recal/CTRL_01.recal.bam -normal CTRL_01 -R /data/references/GRCh38/genome.fa -O variants/EXP_01.mutect2.vcf.gz

Summary: 13 rules, total 86 threads declared, max 16 threads/rule
         13 rules with memory requirements

To execute:  oxo-flow run examples/gallery/14_paired_experiment_control.oxoflow -j 2
```

由于两个样本名称都是硬编码的，计划与模板一致 —— 13 条规则，没有展开，也没有样本就绪块。`mutect2` 命令是教学重点：两个分支的重校准 BAM 都作为 `-I` 输入出现，而 `-normal CTRL_01` 使用 SM 标签指定对照，该标签由 `bwa_mem2_control` 通过读组字符串写入 BAM 头。`haplotype_caller` 仅在对照分支运行（`variants/CTRL_01.g.vcf.gz`）—— 这是刻画正常样本生殖系背景的常用策略。

### DAG 结构 {#dag-structure}

```bash
$ oxo-flow graph examples/gallery/14_paired_experiment_control.oxoflow
Workflow DAG: 13 rules, 12 dependencies
Depth: 8, Width: 2, Critical path: 8 steps

Critical path: fastp_control → bwa_mem2_control → markdup_control → bqsr_control → mutect2 → filter_mutect_calls → annotate_variants → clinical_report
```

`graph` 展示的是模板 DAG（展开前 —— 参见[画廊索引](index.md#quick-start)中的说明）。前四层的每条依赖都留在各自分支内（`bwa_mem2_control [depends: fastp_control]`）—— 两个分支只在 `mutect2` 汇合。

## 预期输出 {#expected-outputs}

| 路径 | 生产者 |
|------|----------|
| `trimmed/EXP_01_R1.fq.gz`, `trimmed/EXP_01_R2.fq.gz` (+ CTRL_01) | `fastp_experiment` / `fastp_control` |
| `aligned/EXP_01.sorted.bam`, `aligned/CTRL_01.sorted.bam` | `bwa_mem2_experiment` / `bwa_mem2_control` |
| `dedup/{EXP_01,CTRL_01}.dedup.bam` + metrics | `markdup_experiment` / `markdup_control` |
| `recal/{EXP_01,CTRL_01}.recal.bam` | `bqsr_experiment` / `bqsr_control` |
| `variants/CTRL_01.g.vcf.gz` | `haplotype_caller` (control only) |
| `variants/EXP_01.mutect2.vcf.gz` | `mutect2` |
| `variants/EXP_01.mutect2.filtered.vcf.gz` | `filter_mutect_calls` |
| `annotated/EXP_01.annotated.vcf.gz` | `annotate_variants` |
| `reports/EXP_01_report.html` | `clinical_report` |

## 接下来？ {#whats-next}

- 扩展规模：[配对实验-对照（多对）](paired-experiment-control-pairs.md) —— 由 `[[pairs]]` 驱动的同一条分析链。
- 操作指南：[实验-对照配对](../how-to/experiment-control-pairing.md) —— 配对语法和命名约定。

!!! note "输入数据和环境"

    `/data/references/...` 和 `raw/` 是占位符；参见[阅读示例输出](index.md#reading-the-example-output)。
