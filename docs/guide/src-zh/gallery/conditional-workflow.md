# 11 — 条件执行 {#11-conditional-execution}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/conditional-workflow/)

规则级 `when` 条件根据配置值切换流程分支：WGS 与 WES 覆盖度模式、可选的质控门槛，以及由标志和阈值控制的下游注释。

!!! info "本示例展示的内容"

    - `when` 支持裸布尔配置键（`config.run_qc`）、字符串比较（`config.sequencing_mode == "WGS"`），以及使用 `&&` / `||` / `!` 的复合表达式
    - 因条件而跳过的规则对其依赖者计为已满足 —— 可以安全地对它们使用 `depends_on`
    - 目录输入会推断出与向这些目录写入数据的生产者之间的边；报告规则仍使用 `depends_on`，以明确保持该顺序
    - 读组在比对阶段设置，使包括 GATK 在内的所有下游工具都能看到正确的 SM 标签

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    A[align] --> C[haplotype_caller]
    A --> D[wes_coverage]
    A --> E[wgs_coverage]
    A2[fastqc] --> F[report]
    C --> G[vep_annotate]
    G --> F
    D --> F
    E --> F
```

`align` 和 `fastqc` 并行启动。比对结果供给三个下游通道：生殖系变异检测，以及两个互斥的覆盖度规则 —— `wgs_coverage` 和 `wes_coverage`，每次调用由 `config.sequencing_mode` 选择其中一个运行。注释由 `config.run_annotation && config.min_coverage >= 20` 控制，最终报告收集所有内容，包括质控分支。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/11_conditional_workflow.oxoflow
--8<-- "examples/gallery/11_conditional_workflow.oxoflow"
```

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/11_conditional_workflow.oxoflow
✓ examples/gallery/11_conditional_workflow.oxoflow — 7 rules, 8 dependencies

  ⚠ Warning: The following input files do not exist:
    - raw/sample_R1.fq.gz
    - raw/sample_R2.fq.gz
    - raw/sample_R1.fq.gz
    - raw/sample_R2.fq.gz
    - qc/
```

关键在于 `✓` 那一行 —— validate 以 0 退出，工作流结构正确；在数据准备好之前，出现输入缺失警告是预期行为（[详情](index.md#reading-the-example-output)）。

### 试运行 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/11_conditional_workflow.oxoflow
Plan: would run: 6 | skip: 1 | completed: 0 (DAG size: 7)
  ...
  4. wes_coverage  [skip: when condition false]
     ...
  5. wgs_coverage  [run: never completed]
     ...

Summary: 7 rules, total 30 threads declared, max 8 threads/rule
         7 rules with memory requirements

To execute:  oxo-flow run examples/gallery/11_conditional_workflow.oxoflow -j 2
```

模板默认设置 `sequencing_mode = "WGS"`，因此 `wes_coverage` 被报告为 `skip: when condition false`，而 `wgs_coverage` 仍保留在计划中。注意，`wes_coverage` 仍出现在 DAG 中 —— 被 `when` 跳过的规则仍保留在图中，但计为已满足，因此报告规则可以同时 `depends_on` 两个覆盖度变体，而绝不会死锁。在 `[config]` 中切换 `sequencing_mode`（并设置一个 `target_bed`），试运行结果也会随之切换。

### DAG 结构 {#dag-structure}

```bash
$ oxo-flow graph examples/gallery/11_conditional_workflow.oxoflow
Workflow DAG: 7 rules, 8 dependencies
Depth: 4, Width: 3, Critical path: 4 steps

Critical path: align → haplotype_caller → vep_annotate → report
```

`graph` 命令展示的是模板 DAG（展开前 —— 参见[画廊索引](index.md#quick-start)中的说明）。关键路径经过变异检测和注释；覆盖度规则与 `fastqc` 是挂接在其上的并行分支。

## 预期输出 {#expected-outputs}

| 路径 | 生产者 |
|------|----------|
| `aligned/sample.sorted.bam` | `align` |
| `qc/sample_R1_fastqc.html`, `qc/sample_R2_fastqc.html` | `fastqc` |
| `qc/sample.mosdepth.summary.txt` | `wes_coverage` 或 `wgs_coverage`（恰好一个） |
| `variants/sample.g.vcf.gz` | `haplotype_caller` |
| `annotated/sample.annotated.vcf.gz` | `vep_annotate`（受条件控制） |
| `reports/sample_report.html` | `report` |

## 接下来？ {#whats-next}

- 操作指南：[条件规则](../how-to/conditional-rules.md) —— 编写 `when` 表达式、支持的运算符和常见条件控制模式。
- 字段参考：[`when` —— 条件规则执行](../reference/workflow-format.md#when-conditional-rule-execution)。

!!! note "输入数据和环境"

    `/data/references/...` 和 `raw/` 是占位符；参见[阅读示例输出](index.md#reading-the-example-output)。
