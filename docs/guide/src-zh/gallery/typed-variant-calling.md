# 17 — 带类型生殖系变异检测 {#17-typed-germline-variant-calling}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/typed-variant-calling/)

[画廊 13](simple-variant-calling.md) 的逐样本 GATK 分析链，增加了完整的
**生物学类型契约**层：每条跨规则边都携带声明的 `[types.*]` 契约 —— 格式、排序顺序、配套索引、参考基因组版本、读组和压缩方式 —— 因此静态 BioType 检查器会在**任何命令运行之前**验证整个数据流。

## 演示内容 {#what-it-demonstrates}

- 具名、可复用的 `[types.<name>]` 表按名称绑定到规则通道
- 逐规则 `[rules.types]` 的 `inputs` / `outputs` 通道映射，跨边配对通道
- 每条跨边界边**两侧都有**契约：生产者格式/排序/索引/版本/读组/压缩与使用方要求对照
- 未类型化的规则（`fastqc`）与类型化规则共存 —— 因为没有规则消耗其输出，检查器保持沉默
- 真实的预检失败：同一流水线只需破坏一个契约，就会在 `validate` 阶段被 `TYPE-001` 诊断拒绝，而不是运行时才失败

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    F[fastp] -->|trimmed_reads| A[bwa_align]
    A -->|sorted_bam| MD[mark_duplicates]
    MD -->|dedup_bam| BR[base_recalibrator]
    MD -->|dedup_bam| AB[apply_bqsr]
    BR -->|recal_table| AB
    AB -->|recal_bam| HC[haplotype_caller]
    Q[fastqc]
```

边标签是跨边的**生物学类型**，也是检查器验证的契约。三个样本（`NA12878`、`NA12891`、`NA12892`）将每条规则展开为三个并行实例。

`fastqc` 与 `fastp` 之间没有连线，因为它是独立的质控分支，而不是修剪之后的步骤：它读取与 `fastp` 相同的原始输入（`raw/{sample}_R1.fastq.gz`、`raw/{sample}_R2.fastq.gz`），写出 `qc/{sample}_R1_fastqc.html` 和 `qc/{sample}_R2_fastqc.html`，且没有规则消耗这些输出；该规则也没有声明 `depends_on`。因此边推断不会添加任何边 —— `fastqc` 是模板图中的 Level-0 规则（`oxo-flow graph -f mermaid` 将其打印为孤立节点），与 `fastp` 及分析链其余部分并行运行。若想检查修剪后的 reads，可再添加一条读取 `trimmed/{sample}_R1.fastq.gz` / `trimmed/{sample}_R2.fastq.gz` 的 fastqc 规则；该规则届时将依赖 `fastp`。

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/17_typed_variant_calling.oxoflow
--8<-- "examples/gallery/17_typed_variant_calling.oxoflow"
```

具名类型在文件顶部声明一次，并由每条规则的 `[rules.types]` 表按名称引用：

| 类型 | 生物学契约 |
|------|---------------------|
| `trimmed_reads` | `fastq`、gzip |
| `sorted_bam` | `bam`、坐标排序、`bai` 索引、`GRCh38`、读组（`ID`/`SM`/`PL`） |
| `dedup_bam` | `bam`、坐标排序、`bai` 索引、`GRCh38`、读组 |
| `recal_table` | `tsv`（无比对契约 —— 不是 reads 文件） |
| `recal_bam` | `bam`、坐标排序、`GRCh38`、读组、**无**配套索引 |
| `germline_gvcf` | `vcf`、bgzip、`GRCh38`、生殖系变异属性 |

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/17_typed_variant_calling.oxoflow
✓ examples/gallery/17_typed_variant_calling.oxoflow — 7 rules, 6 dependencies

  ⚠ Warning: The following input files do not exist:
    - raw/NA12878_R1.fastq.gz
    - raw/NA12878_R2.fastq.gz
    ...
```

Validate 以 0 退出，并报告**没有错误，也没有类型诊断**：每条跨边界边都恰好形成一对匹配的生产者/消费方通道，因此契约得到满足。`raw/` FASTQ 警告与画廊 13 的预期缺失输入提示相同 —— 只有在准备好真实数据后才会消失。

### 契约确实发挥作用 {#the-contract-is-load-bearing}

修改一个使用方要求，使其不再匹配生产者输出 —— 此处要求 `mark_duplicates` 使用 `SAM`，而 `bwa_align` 生成的是 `BAM`：

```toml
[rules.types]
inputs = { aligned = "SAM" }
```

重新运行 `validate` 现在会以一条错误失败关闭：

```text
[TYPE-001] rule 'mark_duplicates': upstream rule 'bwa_align' (aligned -> aligned):
           biological format mismatch: producer emits bam, but consumer requires sam
           → connect an adapter rule to convert bam into sam
```

这正是契约层的意义：生物学不兼容在预检阶段就被发现，而不是在昂贵的比对运行之后。

### 试运行 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/17_typed_variant_calling.oxoflow
Plan: would run: 21 | skip: 0 | completed: 0 (DAG size: 21)
Sample readiness: 0/3 complete, 3 waiting
```

计划与画廊 13 相同 —— 类型是**静态验证层**；它们不改变执行语义，只影响预检接受哪些内容。7 条模板规则展开为 21 个任务（7 条规则 × 3 个样本）。

### DAG 结构 {#dag-structure}

```bash
$ oxo-flow graph examples/gallery/17_typed_variant_calling.oxoflow
Workflow DAG: 7 rules, 6 dependencies
Depth: 6, Width: 2, Critical path: 6 steps

Critical path: fastp → bwa_align → mark_duplicates → base_recalibrator → apply_bqsr → haplotype_caller
```

## 预期输出 {#expected-outputs}

| 路径 | 生产者 | 声明的类型 |
|------|----------|---------------|
| `qc/{sample}_R1_fastqc.html`, `qc/{sample}_R2_fastqc.html` | `fastqc` | （无类型） |
| `trimmed/{sample}_R1.fastq.gz`, `trimmed/{sample}_R2.fastq.gz` | `fastp` | `trimmed_reads` |
| `aligned/{sample}.sorted.bam` | `bwa_align` | `sorted_bam` |
| `dedup/{sample}.dedup.bam` | `mark_duplicates` | `dedup_bam` |
| `recal/{sample}.recal_data.table` | `base_recalibrator` | `recal_table` |
| `recal/{sample}.recal.bam` | `apply_bqsr` | `recal_bam` |
| `variants/{sample}.g.vcf.gz` | `haplotype_caller` | `germline_gvcf` |

## 接下来？ {#whats-next}

- 未带类型的基础流水线：[生殖系变异检测（简单链）](simple-variant-calling.md)
- 带队列联合基因分型的完整流水线：[WGS 生殖系变异检测](wgs-germline.md)
- 字段参考：[生物学类型](../reference/workflow-format.md) —— `[types.*]` 表、`[rules.types]` 通道映射和 `TYPE-0xx` 诊断目录。

!!! note "输入数据和环境"

    `/data/references/...` 和 `raw/` 是占位符；参见[阅读示例输出](index.md#reading-the-example-output)。
