# 15 — 配对实验-对照（多对） {#15-paired-experiment-control-multiple-pairs}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/paired-experiment-control-pairs/)

[配对实验-对照（单对）](paired-experiment-control.md) 的可扩展版本：同一条体细胞分析流水线由 `[[pairs]]` 驱动，使用 `{experiment}` / `{control}` / `{pair_id}` 通配符，为每对样本扇出一个分支。

## 演示内容 {#what-it-demonstrates}

- `[[pairs]]` 条目按配对展开通配符规则；没有配对通配符的聚合规则保持单实例
- 在规则内注明 `--germline-resource` / `--panel-of-normals`，用于生产环境加固
- 逐分支设置读组 SM 标签，使 `Mutect2 -normal {control}` 正确解析

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    FE[fastp_experiment] --> BE[bwa_mem2_experiment]
    FE --> BC[bwa_mem2_control]
    FC[fastp_control] --> BE
    FC --> BC
    BE --> ME[markdup_experiment]
    BE --> MC[markdup_control]
    BC --> ME
    BC --> MC
    ME --> RE[bqsr_experiment]
    ME --> RC[bqsr_control]
    MC --> RE
    MC --> RC
    RE --> MU[mutect2]
    RC --> MU
    MU --> FM[filter_mutect_calls]
    FM --> AN[annotate_somatic]
    AN --> CR[clinical_report]
```

这是模板 DAG（`oxo-flow graph`：12 条规则、17 条依赖）。在模板层面，相邻阶段的 experiment 与 control 规则完全交叉连接。仍含通配符的使用方输入按*位置模板统一*（issue #863）与生产者输出匹配：每个 `{...}` 占位符都改写成 `{}`，因此 `trimmed/{experiment}_R1.fq.gz` 与 `trimmed/{control}_R1.fq.gz` 都规范化为 `trimmed/{}_R1.fq.gz`，两个通配符名称可以互换。于是 `bwa_mem2_control` 同时把 `fastp_control` 和 `fastp_experiment` 列为生产者（画廊工作流 15；`graph` 输出 `bwa_mem2_control [depends: fastp_control, fastp_experiment]`）。展开时通配符按配对解析并移除跨分支边（`oxo-flow graph --expanded`：24 条规则、22 条依赖）：`bwa_mem2_control_CASE_001` 只依赖 `fastp_control_CASE_001`，`mutect2_CASE_001` 依赖 `bqsr_experiment_CASE_001` 和 `bqsr_control_CASE_001`。对于两个 `[[pairs]]` 条目（CASE_001、CASE_002），每条配对规则产生两个实例（`fastp_control_CASE_001`、`fastp_control_CASE_002` 等），`mutect2` 消耗该配对重校准后的实验和对照 BAM。配对作用域内的分析链最终生成逐配对临床报告。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/15_paired_experiment_control_pairs.oxoflow
--8<-- "examples/gallery/15_paired_experiment_control_pairs.oxoflow"
```

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/15_paired_experiment_control_pairs.oxoflow
✓ examples/gallery/15_paired_experiment_control_pairs.oxoflow — 12 rules, 17 dependencies

  ⚠ Warning: The following input files do not exist:
    - raw/EXP_01_R1.fq.gz
    - raw/EXP_01_R2.fq.gz
    - raw/CTRL_01_R1.fq.gz
    - raw/CTRL_01_R2.fq.gz
    - raw/EXP_02_R1.fq.gz
    ...
```

关键在于 `✓` 那一行 —— validate 以 0 退出，工作流结构正确；在数据准备好之前，出现输入缺失警告是预期行为（[详情](index.md#reading-the-example-output)）。

### 试运行 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/15_paired_experiment_control_pairs.oxoflow
Plan: would run: 24 | skip: 0 | completed: 0 (DAG size: 24)
Sample readiness: 0/4 complete, 4 waiting
    ⏳ EXP_01 (missing: raw/EXP_01_R1.fq.gz +1 more)
    ⏳ CTRL_01 (missing: raw/CTRL_01_R1.fq.gz +1 more)
    ⏳ EXP_02 (missing: raw/EXP_02_R1.fq.gz +1 more)
    ⏳ CTRL_02 (missing: raw/CTRL_02_R1.fq.gz +1 more)
  ...

17. mutect2_CASE_001  [run: never completed]
     outputs: ["variants/CASE_001.mutect2.vcf.gz"]
     command: # Production runs should also pass --germline-resource and --panel-of-normals
gatk Mutect2 ... -I recal/EXP_01.recal.bam -I recal/CTRL_01.recal.bam -normal CTRL_01 -O variants/CASE_001.mutect2.vcf.gz

Summary: 24 rules, total 152 threads declared, max 16 threads/rule
         24 rules with memory requirements

To execute:  oxo-flow run examples/gallery/15_paired_experiment_control_pairs.oxoflow -j 2
```

12 条模板规则展开为 24 个任务 —— 每条配对作用域规则对每个 `[[pairs]]` 条目运行一次，实例名称以 `pair_id` 为键（`fastp_control_CASE_001`、`mutect2_CASE_001`、`clinical_report_CASE_001` 等）。将 `mutect2` 命令与工作流 14 比较：那里的 `-I recal/EXP_01.recal.bam` 和 `-normal CTRL_01` 是字面值，而这里由 `{experiment}` 和 `{control}` 按配对解析。规则内关于 `--germline-resource` 和 `--panel-of-normals` 的注释被原样带入命令 —— 生产运行应取消这些标志的注释，并填入真实资源路径。

### DAG 结构 {#dag-structure}

```bash
$ oxo-flow graph examples/gallery/15_paired_experiment_control_pairs.oxoflow
Workflow DAG: 12 rules, 17 dependencies
Depth: 8, Width: 2, Critical path: 8 steps

Critical path: fastp_control → bwa_mem2_control → markdup_control → bqsr_control → mutect2 → filter_mutect_calls → annotate_somatic → clinical_report
```

`graph` 展示的是模板 DAG（展开前 —— 参见[画廊索引](index.md#quick-start)中的说明）。与单对工作流 14 不同，模板图中**每一层都显示跨分支依赖** —— `bwa_mem2_control [depends: fastp_control, fastp_experiment]` 和 `markdup_control [depends: bwa_mem2_control, bwa_mem2_experiment]`。这只是模板推断的产物，而非真实数据流：通配符尚未展开时，含通配符的输入通过规范模板（`canonical_template`：每个 `{...}` 变为 `{}`，issue #863）与生产者输出统一，因此 `trimmed/{experiment}_R1.fq.gz` 与 `trimmed/{control}_R1.fq.gz` 共享规范形式 `trimmed/{}_R1.fq.gz`，两个分支于是互相连接。（正则 `\S+` 路径只适用于使用方输入完全不含通配符的情况——即具体路径与生产者输出模板匹配，如 [cohort-analysis](cohort-analysis.md) 和 [wgs-germline](wgs-germline.md) 页面中的 `genotype_gvcfs`。）逐配对展开后跨边消失 —— 运行 `oxo-flow graph --expanded`（24 条规则、22 条依赖）可以看到每个配对的链只依赖各自的上游实例。

## 预期输出 {#expected-outputs}

| 路径 | 生产者 |
|------|----------|
| `trimmed/{experiment}_R1.fq.gz`, `trimmed/{control}_R1.fq.gz`, … | `fastp_experiment` / `fastp_control` |
| `aligned/{experiment}.sorted.bam`, `aligned/{control}.sorted.bam` | `bwa_mem2_experiment` / `bwa_mem2_control` |
| `dedup/{experiment}.dedup.bam`, `dedup/{control}.dedup.bam` | `markdup_experiment` / `markdup_control` |
| `recal/{experiment}.recal.bam`, `recal/{control}.recal.bam` | `bqsr_experiment` / `bqsr_control` |
| `variants/{pair_id}.mutect2.vcf.gz` | `mutect2` |
| `variants/{pair_id}.mutect2.filtered.vcf.gz` | `filter_mutect_calls` |
| `annotated/{pair_id}.annotated.vcf.gz` | `annotate_somatic` |
| `reports/{pair_id}_clinical_report.html` | `clinical_report` |

对于随附的 `[[pairs]]` 表，`{pair_id}` 解析为 `CASE_001`（肺腺癌）和 `CASE_002`（结直肠癌）。

## 接下来？ {#whats-next}

- 单对版本：[配对实验-对照（单对）](paired-experiment-control.md) —— 硬编码、易读的流水线变体。
- 字段参考：[`pairs` —— 实验-对照配对](../reference/workflow-format.md#pairs-experiment-control-pairing)。

!!! note "输入数据和环境"

    `/data/references/...` 和 `raw/` 是占位符；参见[阅读示例输出](index.md#reading-the-example-output)。
