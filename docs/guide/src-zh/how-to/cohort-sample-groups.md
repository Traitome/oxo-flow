# 使用样本组进行队列研究 {#cohort-studies-with-sample-groups}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/cohort-sample-groups/)

本指南介绍如何使用 `[[sample_groups]]` 在整个队列中运行逐样本和逐组分析。

## 问题 {#problem}

群体规模研究要求相同流水线步骤对每个组中的每个样本独立运行。为 50+ 样本手动复制规则既容易出错，又难以维护。

## 解决方案：`[[sample_groups]]` {#solution-sample_groups}

每组定义一个 `[[sample_groups]]` 块。每块包含样本 ID 列表。使用 `{sample}` 或 `{group}` 占位符的规则会按每个 `(group, sample)` 组合展开一次。

```toml
[[sample_groups]]
name    = "control"
samples = ["CTRL_001", "CTRL_002", "CTRL_003"]

[[sample_groups]]
name    = "case"
samples = ["CASE_001", "CASE_002"]
```

## 通配符占位符 {#wildcard-placeholders}

| 占位符 | 替换为 |
|---|---|
| `{sample}` | 单个样本名称 |
| `{group}` | 此样本所属组名称 |

## 展开后的规则名称 {#expanded-rule-names}

对于上述组中的 `align` 规则，引擎生成：

- `align_control_CTRL_001`
- `align_control_CTRL_002`
- `align_control_CTRL_003`
- `align_case_CASE_001`
- `align_case_CASE_002`

不**引用** `{sample}` 或 `{group}` 的规则（例如接收整个 `qc/` 目录的 `multiqc` 步骤）只运行一次，并保持原样。

## 组元数据 {#group-metadata}

为每组附加任意元数据，供下游报告使用：

```toml
[[sample_groups]]
name    = "treatment_arm_A"
samples = ["PT_A001", "PT_A002"]
[sample_groups.metadata]
drug  = "compound_X"
dose  = "100mg"
```

## 最小示例 {#minimal-example}

```toml
[workflow]
name = "cohort-minimal"

[config]
reference = "/data/ref/hg38.fa"

[[sample_groups]]
name    = "healthy"
samples = ["H001", "H002"]

[[sample_groups]]
name    = "disease"
samples = ["D001", "D002", "D003"]

[[rules]]
name   = "align"
input  = ["raw/{sample}_R1.fq.gz", "raw/{sample}_R2.fq.gz"]
output = ["aligned/{sample}.bam"]
shell  = "bwa mem -t {threads} -R '@RG\tID:{sample}\tSM:{sample}\tPL:ILLUMINA' {config.reference} {input[0]} {input[1]} | samtools sort -o {output[0]}"

[rules.resources]
threads = 8

[[rules]]
name   = "haplotype_caller"
input  = ["aligned/{sample}.bam"]
output = ["gvcf/{sample}.g.vcf.gz"]
shell  = "gatk HaplotypeCaller -I {input[0]} -R {config.reference} -O {output[0]} -ERC GVCF"

[rules.resources]
threads = 4

# Aggregation step — runs ONCE for all samples.
# The qc/ directory input infers edges to producers writing under it;
# depends_on keeps that ordering explicit (declared names expand to all
# sample instances).
[[rules]]
name   = "multiqc"
input  = ["qc/"]
output = ["reports/multiqc_report.html"]
shell  = "multiqc qc/ -o reports/"
depends_on = ["align"]
```

## 组合组与配对 {#combining-groups-and-pairs}

可以在同一工作流中同时使用 `[[sample_groups]]` 和 `[[pairs]]`。它们独立展开：组通配符规则按样本展开，配对通配符规则按配对展开。

!!! warning "重复样本归属"

    同时出现在用户声明组和配对中的样本是**合法的**，但引擎会在解析时警告：除非每条规则路径都区分实例（例如包含 `{group}` 组件），否则它们共享输出路径，其中一个会在消耗另一个数据时被跳过并视为最新。警告每次解析打印一次，并列出所有重复项。修复方法见[重复样本归属](../reference/workflow-format.md#combining-groups-and-pairs-duplicate-sample-ownership)。

## 完整示例 {#full-example}

参见 [`examples/gallery/12_cohort_analysis.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/12_cohort_analysis.oxoflow)，了解包含质控、比对、去重、逐样本 GVCF 检测、队列联合基因分型和 MultiQC 聚合的完整群体基因组学流水线。

---

## 从外部文件加载组 {#loading-groups-from-external-file}

对于具有许多组和样本的大型队列，请在 `[workflow]` 中使用 `sample_groups_file`，而不是内联 `[[sample_groups]]`：

```toml
[workflow]
name = "cohort-analysis"
sample_groups_file = "metadata/groups.tsv"  # or .csv, .json
```

支持的格式：

### TSV 格式 {#tsv-format}

每组一行；`samples` 列以逗号分隔。CSV 使用相同布局（以 `,` 为分隔符）。每行必须为每列提供单元格 —— 行过短会导致表解析失败：

```tsv
name	samples
healthy	H001,H002
disease	D001,D002
```

`name` 和 `samples` 之外的列会成为组元数据 —— 参见[表列作为组元数据](../reference/workflow-format.md#sheet-columns-as-group-metadata)。

`name` 和 `samples` 列均为**必需** —— 缺少任一列会在解析时失败，错误消息中包含模式契约。组名 `auto-discovered` 为引擎保留（参见 [sample_groups](../reference/workflow-format.md#sample_groups-multi-sample-cohorts)），在表中也会被拒绝 —— 包括通过重入检查点。

!!! note "CSV：为逗号分隔的样本加引号"

    在 CSV 中，`samples` 单元格本身必须加引号，否则样本列表会溢出到其他列：

    ```csv
    name,samples
    healthy,"H001,H002"
    disease,"D001,D002"
    ```

    （TSV 无需引号 —— 逗号不是分隔符。）

!!! note "相对表路径"

    相对 `sample_groups_file` 路径相对于**工作流目录**（包含 `.oxoflow` 文件的目录），而不是当前工作目录 —— 因此可在项目内任意位置运行 `oxo-flow run …`。

对于带元数据的组，使用 JSON 格式。

### JSON 格式 {#json-format}

```json
[
  {
    "name": "treatment_arm_A",
    "samples": ["PT_A001", "PT_A002"],
    "metadata": {
      "drug": "compound_X",
      "dose": "100mg"
    }
  },
  {
    "name": "treatment_arm_B",
    "samples": ["PT_B001", "PT_B002"],
    "metadata": {
      "drug": "compound_Y",
      "dose": "50mg"
    }
  }
]
```

可以将内联 `[[sample_groups]]` 与 `sample_groups_file` 结合使用 —— 两个来源的条目会合并。

!!! tip "外部文件优势"

    - 轻松管理大型队列定义
    - 在多个工作流间共享组定义
    - 更新样本列表无需修改工作流文件
    - 支持用于下游报告的元数据

## 试验子集 {#pilot-subsets}

对于大型队列，扩展前先在子集上测试完整流水线 —— 无需修改工作流：

```bash
# Pilot: first 2 samples of the cohort, full pipeline
oxo-flow run cohort.oxoflow --samples first:2

# Scale up: completed pilot samples are skipped automatically
oxo-flow run cohort.oxoflow
```

`--samples` 过滤此处声明的每个来源（`[[sample_groups]]`、`sample_groups_file`、`sample_pattern`），并剔除样本已被过滤的 `[[pairs]]`。详情见[试验运行](../commands/run.md#pilot-runs-and-scale-up)。

当队列数据分批到达时（测序中心数天内交付 fastq 文件），使用 [`dry-run`](../commands/dry-run.md#sample-readiness) 检查就绪状态，并通过 [`--samples ready`](../commands/run.md#incremental-data-arrival-samples-ready) 运行已完成的部分。

## 在命令行选择样本 {#selecting-samples-on-the-command-line}

`--samples` 是唯一选择入口。一个参数，三种正交语义 —— **替换**、**追加**和**过滤**（按名称、试验规模或就绪状态）：

| 规格 | 语义 |
| --- | --- |
| `--samples @sheet.tsv` | **替换** —— 表中的组成为运行集，覆盖工作流内联/自动发现/文件加载的组 |
| `--samples +@sheet.tsv` | **追加** —— 同名组合并（并集、去重）；添加新组名。`[[pairs]]` 不变：追加只能增加样本 |
| `--samples S1,S2` | 对已声明样本的工作流进行**过滤**（未知名称失败 —— 不产生幽灵样本）；对完全未携带样本的工作流进行**声明**（模板工作流调用模式） |
| `--samples first:3` / `--samples ready` | **过滤** —— 将（可能已替换、追加或声明的）集合缩窄为子集/入口输入完整的样本（参见[增量数据到达](../commands/run.md#incremental-data-arrival-samples-ready)） |

表规格按顺序应用，可与过滤器组合：`--samples @real.tsv,first:2` 先替换为 `real.tsv`，再运行前两个。后续 `@path` 会重置先前的 `+@path` 追加（最后一次替换优先）。

### 用真实标识符替换测试样本 {#replacing-fixture-samples-with-real-identifiers}

调用侧的核心场景：工作流附带测试名称（如 `S1`/`S2`），调用者运行真实标识符而无需编辑文件：

```bash
# samplesheet.tsv: one group per row (TSV / CSV / JSON)
#   name     samples
#   cohort   SRR6357072,SRR6357076

oxo-flow run cohort.oxoflow --samples @samplesheet.tsv
```

表中的组会**替换**内联 `[[sample_groups]]`（以及任何 `sample_pattern` / `sample_groups_file` 来源）。工作流从未声明的样本会作为新样本**添加**，因此 `{group}`/`{sample}` 展开会绑定到覆盖值。实验/对照不再选中的 `[[pairs]]` 会被移除，已移除组的过期注入 `samples_<group>` 配置键会被清理。没有数据行（或样本为空）的表会使运行明确失败 —— 绝不会静默回退到工作流自身样本。

### 向队列追加样本 {#appending-to-a-cohort}

```bash
# Adds S3 to the declared cohort (S2 is deduplicated):
#   name     samples
#   cohort   S2,S3
oxo-flow run cohort.oxoflow --samples +@more.tsv
```

同名组与已声明样本合并（并集、去重、保留原顺序）；新组名会添加整个新组。`[[pairs]]` 保持声明状态 —— 追加绝不会移除配对的任一侧。
