# 实验-对照配对变异检测 {#experiment-control-paired-variant-calling}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/experiment-control-pairing/)

本指南介绍如何使用 `[[pairs]]` 功能运行实验-对照配对变异流水线。

## 问题 {#problem}

比较变异检测工作流经常需要**同时**处理实验和对照样本：每个调用器接收两个 BAM，并使用对照去除背景或基线信号。如果没有一等公民配对支持，就必须为每个病例手动复制规则。

## 解决方案：`[[pairs]]` {#solution-pairs}

为每个患者病例定义一个 `[[pairs]]` 条目。使用 `{experiment}`、`{control}` 或 `{pair_id}` 占位符的规则会自动展开为每对样本一条具体规则。

```toml
[workflow]
name = "somatic-calling"

[[pairs]]
pair_id = "CASE_001"
experiment = "EXP_01"
control    = "CTRL_01"

[[pairs]]
pair_id = "CASE_002"
experiment = "EXP_02"
control    = "CTRL_02"
```

## 通配符占位符 {#wildcard-placeholders}

| 占位符 | 替换为 |
|---|---|
| `{experiment}` | 该配对的实验样本名称 |
| `{control}` | 该配对的对照样本名称 |
| `{pair_id}` | 唯一配对标识符 |

占位符可用于 `input`、`output` 和 `shell` 字段。

## 展开后的规则名称 {#expanded-rule-names}

名为 `mutect2` 的规则在 `CASE_001` 和 `CASE_002` 两个配对下会生成：

- `mutect2_CASE_001`
- `mutect2_CASE_002`

不**引用**任何配对占位符的规则（例如 `multiqc` 聚合步骤）保持原样。

## 最小示例 {#minimal-example}

```toml
[workflow]
name = "somatic-minimal"

[config]
reference = "/data/ref/hg38.fa"

[[pairs]]
pair_id = "PT001"
experiment = "PT001_EXP"
control    = "PT001_CTRL"

[[rules]]
name   = "align_experiment"
input  = ["raw/{experiment}_R1.fq.gz", "raw/{experiment}_R2.fq.gz"]
output = ["aligned/{experiment}.bam"]
shell  = "bwa mem -t 8 -R '@RG\tID:{experiment}\tSM:{experiment}\tPL:ILLUMINA' {config.reference} {input[0]} {input[1]} | samtools sort -o {output[0]}"

[rules.resources]
threads = 8

[[rules]]
name   = "align_control"
input  = ["raw/{control}_R1.fq.gz", "raw/{control}_R2.fq.gz"]
output = ["aligned/{control}.bam"]
shell  = "bwa mem -t 8 -R '@RG\tID:{control}\tSM:{control}\tPL:ILLUMINA' {config.reference} {input[0]} {input[1]} | samtools sort -o {output[0]}"

[rules.resources]
threads = 8

[[rules]]
name   = "mutect2"
input  = ["aligned/{experiment}.bam", "aligned/{control}.bam"]
output = ["variants/{pair_id}.vcf.gz"]
shell  = "gatk Mutect2 -R {config.reference} -I {input[0]} -I {input[1]} -normal {control} -O {output[0]}"

[rules.resources]
threads = 4
```

运行 `oxo-flow run somatic-minimal.oxoflow` 时，内部会展开为三条规则：`align_experiment_PT001`、`align_control_PT001` 和 `mutect2_PT001`。

## 验证展开 {#validate-expansion}

执行前使用 `oxo-flow dry-run` 查看展开后的规则集：

```bash
oxo-flow dry-run somatic-minimal.oxoflow
```

## 完整示例 {#full-example}

参见 [`examples/gallery/15_paired_experiment_control_pairs.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/15_paired_experiment_control_pairs.oxoflow)，了解包含比对、去重、变异检测、过滤和 HTML 报告生成的完整临床 WGS 体细胞检测流水线。

---

## 从外部文件加载配对 {#loading-pairs-from-external-file}

对于数百或数千对样本的大型队列研究，请在 `[workflow]` 中使用 `pairs_file`，而不是内联 `[[pairs]]`：

```toml
[workflow]
name = "somatic-calling"
pairs_file = "metadata/pairs.tsv"  # or .csv, .json
```

支持的格式：

### TSV 格式 {#tsv-format}

```tsv
pair_id	experiment	control
CASE_001	EXP_01	CTRL_01
CASE_002	EXP_02	CTRL_02
```

### CSV 格式 {#csv-format}

```csv
pair_id,experiment,control
CASE_001,EXP_01,CTRL_01
CASE_002,EXP_02,CTRL_02
```

### JSON 格式 {#json-format}

```json
[
  {"pair_id": "CASE_001", "experiment": "EXP_01", "control": "CTRL_01"},
  {"pair_id": "CASE_002", "experiment": "EXP_02", "control": "CTRL_02"}
]
```

可以将内联 `[[pairs]]` 与 `pairs_file` 结合使用 —— 两个来源的条目会合并。

---

## 从文件模式自动发现 {#auto-discovery-from-file-pattern}

对于配对 BAM 文件已存在的工作流，可使用 `pairs_pattern` 扫描文件系统自动发现配对：

```toml
[workflow]
name = "somatic-calling"
pairs_pattern = "aligned/{pair_id}/{experiment}_vs_{control}.bam"
```

对于文件 `aligned/CASE_001/EXP_01_vs_CTRL_01.bam`，会创建：

- `pair_id = CASE_001`
- `experiment = EXP_01`
- `control = CTRL_01`

模式必须包含 `{pair_id}`、`{experiment}` 和 `{control}` 通配符。还支持可选的 `{experiment_type}`。

!!! tip "自动发现的优势"

    - 无需手动定义配对
    - 添加新的配对文件时自动适应
    - 适用于任何包含所需通配符的文件命名约定
