# 你的第一个工作流 {#your-first-workflow}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/tutorials/first-workflow/)

本教程带你从零构建一个贴近实际使用的生物信息学工作流。你将创建一条质控流水线，先用 FastQC 和 fastp 处理 FASTQ 文件，再生成汇总报告。

---

## 前提条件 {#prerequisites}

- [已安装 oxo-flow](./installation.md)
- 双端 FASTQ 文件（或自行创建测试文件）
- 环境管理需要 **conda** 或 **mamba**。
    - *如果没有，我们推荐 [Miniforge3](https://github.com/conda-forge/miniforge#miniforge3)，它同时包含 conda 和 mamba。*

---

## 1. 设置项目 {#1-set-up-the-project}

```bash
oxo-flow init qc-pipeline
cd qc-pipeline
```

---

## 2. 创建环境文件 {#2-create-environment-files}

为质控工具创建 conda 环境文件：

```yaml
# envs/qc.yaml
name: qc
channels:
  - bioconda
  - conda-forge
dependencies:
  - fastqc=0.12.1
  - fastp=1.3.6
  - multiqc=1.35
```

---

## 3. 编写工作流 {#3-write-the-workflow}

将 `qc-pipeline.oxoflow` 替换为：

!!! tip "配置语法"
    `{config.samples_dir}` 引用 `[config]` 部分定义的 `samples_dir` 变量。这样可以集中管理路径和设置。

!!! info "通配符模式"
    下方文件路径中的 `{sample}` 是**通配符**。要展开它，请在 `[workflow]` 部分声明 `sample_pattern`。oxo-flow 会扫描 `raw_data` 目录中匹配 `{sample}_R1.fastq.gz` 的文件，提取样本名称，并为找到的每个样本自动生成任务。

```toml
[workflow]
name = "qc-pipeline"
version = "1.0.0"
description = "Quality control for paired-end sequencing data"
author = "Your Name"
sample_pattern = "raw_data/{sample}_R1.fastq.gz"   # ← {config.*} is expanded here too: "{config.samples_dir}/{sample}_R1.fastq.gz" works

[config]
samples_dir = "raw_data"
results_dir = "results"

[defaults]
threads = 4
memory = "8G"

[[rules]]
name = "fastqc_raw"
input = [
    "{config.samples_dir}/{sample}_R1.fastq.gz",
    "{config.samples_dir}/{sample}_R2.fastq.gz"
]
output = [
    "{config.results_dir}/fastqc/{sample}_R1_fastqc.html",
    "{config.results_dir}/fastqc/{sample}_R1_fastqc.zip",
    "{config.results_dir}/fastqc/{sample}_R2_fastqc.html",
    "{config.results_dir}/fastqc/{sample}_R2_fastqc.zip"
]
environment = { conda = "envs/qc.yaml" }
shell = """
mkdir -p {config.results_dir}/fastqc
fastqc {input} -o {config.results_dir}/fastqc -t {threads}
"""

[[rules]]
name = "fastp_trim"
input = [
    "{config.samples_dir}/{sample}_R1.fastq.gz",
    "{config.samples_dir}/{sample}_R2.fastq.gz"
]
output = [
    "{config.results_dir}/trimmed/{sample}_R1.fastq.gz",
    "{config.results_dir}/trimmed/{sample}_R2.fastq.gz",
    "{config.results_dir}/trimmed/{sample}_fastp.html",
    "{config.results_dir}/trimmed/{sample}_fastp.json"
]
environment = { conda = "envs/qc.yaml" }
shell = """
mkdir -p {config.results_dir}/trimmed
fastp \
  --in1 {config.samples_dir}/{sample}_R1.fastq.gz \
  --in2 {config.samples_dir}/{sample}_R2.fastq.gz \
  --out1 {config.results_dir}/trimmed/{sample}_R1.fastq.gz \
  --out2 {config.results_dir}/trimmed/{sample}_R2.fastq.gz \
  --html {config.results_dir}/trimmed/{sample}_fastp.html \
  --json {config.results_dir}/trimmed/{sample}_fastp.json \
  --thread {threads}
"""

[[rules]]
name = "fastqc_trimmed"
input = [
    "{config.results_dir}/trimmed/{sample}_R1.fastq.gz",
    "{config.results_dir}/trimmed/{sample}_R2.fastq.gz"
]
output = [
    "{config.results_dir}/fastqc_trimmed/{sample}_R1_fastqc.html",
    "{config.results_dir}/fastqc_trimmed/{sample}_R1_fastqc.zip"
]
environment = { conda = "envs/qc.yaml" }
shell = """
mkdir -p {config.results_dir}/fastqc_trimmed
fastqc {input} -o {config.results_dir}/fastqc_trimmed -t {threads}
"""

[[rules]]
name = "multiqc"
input = [
    "{config.results_dir}/fastqc/sample1_R1_fastqc.html",
    "{config.results_dir}/fastqc_trimmed/sample1_R1_fastqc.html"
]
output = [
    "{config.results_dir}/multiqc/multiqc_report.html"
]
environment = { conda = "envs/qc.yaml" }
shell = """
mkdir -p {config.results_dir}/multiqc
multiqc {config.results_dir} -o {config.results_dir}/multiqc --force
"""

[rules.resources]
threads = 2  # override [defaults] threads = 4 — aggregation is I/O-light
```

---

## 4. 理解依赖图 {#4-understand-the-dependency-graph}

工作流形成如下 DAG：

```mermaid
graph TD
    A[fastqc_raw] --> D[multiqc]
    B[fastp_trim] --> C[fastqc_trimmed]
    C --> D
```

- `fastqc_raw` 和 `fastp_trim` 可以并行运行（彼此无依赖）
- `fastqc_trimmed` 依赖 `fastp_trim` 的输出 —— 因为其 `input` 文件与 `fastp_trim` 的 `output` 文件匹配，自动推断
- `multiqc` 聚合两轮质控 —— 两个输入分别是 `fastqc_raw` 和 `fastqc_trimmed` 生成的 `sample1` 报告。注意，`fastp_trim` 与 `multiqc` **没有直接边**：修剪后的数据本身不是 multiqc 输入；multiqc 通过 `fastqc_trimmed` 的传递依赖隐式等待它。由于 `multiqc` 的输入和输出都不含 `{sample}`，它保持为**单个任务**，等待两个逐样本质控分支。

!!! tip "并行调度"
    引擎不会串行化整条流水线。`fastqc_raw` 会**立即与 `fastp_trim` 并行启动** —— 它从不等待修剪数据。只有 `fastqc_trimmed` 等待 `fastp_trim` 完成，`multiqc` 等待两轮质控。在多核机器上，原始质控和修剪同时运行。

!!! info "两种依赖机制"
    oxo-flow 支持两种依赖声明方式：

    1. **基于文件（自动）** —— 如果规则 B 的 `input` 与规则 A 的 `output` 匹配，则自动推断依赖边。本教程只使用此机制：`fastp_trim → fastqc_trimmed`（修剪后的 reads）和 `fastqc_raw / fastqc_trimmed → multiqc`（质控报告）。
    2. **`depends_on`（显式）** —— 列出必须先完成的规则名称，即使不存在直接文件匹配。适用于无输出的设置规则：

    ```toml
    [[rules]]
    name = "setup_dirs"
    output = []                  # no files to match!
    shell = "mkdir -p results"

    [[rules]]
    name = "align"
    depends_on = ["setup_dirs"]  # ← explicit ordering, no file to match
    shell = "bwa mem ..."
    ```

    尽可能优先使用基于文件的推断 —— 它使数据流自我说明。只有无法仅通过文件匹配表达顺序时才使用 `depends_on`。

---

## 5. 准备测试数据 {#5-prepare-test-data}

本教程创建最小测试文件供 oxo-flow 处理。这些文件必须是*可解析* FASTQ —— 每条记录占 4 行，且序列行和质量行长度相同 —— 否则 FastQC/fastp 会因 `SequenceFormatException` 中止，而不是生成报告：

```bash
mkdir -p raw_data
# 10 synthetic 60 bp reads per file (varied sequence, Q40 qualities).
for sample in sample1 sample2; do
  for read in 1 2; do
    awk -v sample="$sample" 'BEGIN {
      bases = "ACGT"
      for (i = 1; i <= 10; i++) {
        seq = ""
        for (j = 0; j < 60; j++) seq = seq substr(bases, (i + j) % 4 + 1, 1)
        qual = ""
        for (j = 0; j < 60; j++) qual = qual "I"
        print "@" sample ":" i
        print seq
        print "+"
        print qual
      }
    }' | gzip > "raw_data/${sample}_R${read}.fastq.gz"
  done
done
```

每个文件最终包含 10 条有效记录，例如：

```
@sample1:1
CGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTA
+
IIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII
```

---

## 6. 验证和预览 {#6-validate-and-preview}

```bash
oxo-flow validate qc-pipeline.oxoflow
# ✓ qc-pipeline.oxoflow — 4 rules, 3 dependencies

oxo-flow dry-run qc-pipeline.oxoflow
```

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
INFO Auto-discovered 2 samples from pattern 'raw_data/{sample}_R1.fastq.gz'
Plan: would run: 7 | skip: 0 | completed: 0 (DAG size: 7)
  1. fastp_trim_auto-discovered_sample1
     threads=4
     env=conda
     memory=8G
     outputs: ["results/trimmed/sample1_R1.fastq.gz", "results/trimmed/sample1_R2.fastq.gz", ...]
     command: mkdir -p results/trimmed
fastp --in1 raw_data/sample1_R1.fastq.gz --in2 raw_data/sample1_R2.fastq.gz --out1 results/trimmed/sample1_R1.fastq.gz --out2 results/trimmed/sample1_R2.fastq.gz --html results/trimmed/sample1_fastp.html --json results/trimmed/sample1_fastp.json --thread 4

  2. fastp_trim_auto-discovered_sample2
     threads=4
     env=conda
     memory=8G
     outputs: ["results/trimmed/sample2_R1.fastq.gz", "results/trimmed/sample2_R2.fastq.gz", ...]

  3. fastqc_raw_auto-discovered_sample1
     threads=4
     env=conda
     memory=8G
     outputs: ["results/fastqc/sample1_R1_fastqc.html", ...]

  4. fastqc_raw_auto-discovered_sample2
     threads=4
     env=conda
     memory=8G
     outputs: ["results/fastqc/sample2_R1_fastqc.html", ...]

  5. fastqc_trimmed_auto-discovered_sample1
     threads=4
     env=conda
     memory=8G
     outputs: ["results/fastqc_trimmed/sample1_R1_fastqc.html", ...]

  6. fastqc_trimmed_auto-discovered_sample2
     threads=4
     env=conda
     memory=8G
     outputs: ["results/fastqc_trimmed/sample2_R1_fastqc.html", ...]

  7. multiqc
     threads=2
     env=conda
     memory=8G
     outputs: ["results/multiqc/multiqc_report.html"]
     command: mkdir -p results/multiqc
multiqc results -o results/multiqc --force

Summary: 7 rules, total 26 threads declared, max 4 threads/rule
         7 rules with memory requirements
         1 sample group, 0 pairs

To execute:  oxo-flow run qc-pipeline.oxoflow -j 2
```

试运行已将 `{sample}` 通配符展开为逐样本任务：三条逐样本规则变为每个发现的样本一个任务（`_auto-discovered_sample1`、`_auto-discovered_sample2`），而 `multiqc`（输入输出均不含 `{sample}`）保持单任务，共 7 个任务。（上方记录经过删节 —— 真实输出还打印检查点行、每个具体路径的任务 `input ✓/✗` 状态，以及每个任务的 `command:` 行。）没有规则能生成的必需源输入缺失，或 shell 被 E011 阻止时，`dry-run` 也会失败（非零退出，并给出与 `run` 相同的拒绝原因，但仍打印计划供检查，不提供建议运行命令）；输入缺失的可选规则会被归类为跳过，计划仍可运行。

!!! warning "`validate` 只警告，不设门禁"

    `✓ qc-pipeline.oxoflow — 4 rules, 3 dependencies` 行只说明工作流解析成功 —— 即使有警告，`validate` 也退出 `0`。输入文件缺失、`sample_pattern` 未匹配文件，或 `{sample}` 通配符没有声明样本来源（没有 `sample_pattern`、`[[sample_groups]]` 或 `[[pairs]]`）—— 都显示为该行下方的警告。请阅读：真正失败的是 `run` —— 规则输入缺失或通配符无法绑定时，它非零退出。

!!! warning "聚合规则不得逐样本展开"

    本教程早期版本将 `multiqc` 的输入绑定到 `{sample}` 通配符，使聚合规则展开为每个样本一个任务。由于每个任务都聚合同一个 `results` 目录并写入同一批 `results/multiqc/` 输出，逐样本任务会**并发**运行；两个 MultiQC 进程同时清除并写入 `results/multiqc/multiqc_data`，因此以 `FileExistsError`/`FileNotFoundError` 失败。这类工作流重新运行时会失败；上方列表已使用修正形式。当聚合规则的输出不含逐样本路径时，绝不要在输入中保留 `{sample}`。

    修正形式将聚合绑定到一个样本的输出，让 MultiQC 自己重新扫描整个 `results/` 树（它会收集每个样本的报告）：

    ```toml
    [[rules]]
    name = "multiqc"
    input = [
        "{config.results_dir}/fastqc/sample1_R1_fastqc.html",
        "{config.results_dir}/fastqc_trimmed/sample1_R1_fastqc.html"
    ]
    output = [ "{config.results_dir}/multiqc/multiqc_report.html" ]
    ```

    规则不再包含 `{sample}`，因此成为单任务，通过文件匹配等待 `fastqc_raw`/`fastqc_trimmed`，最终报告覆盖所有样本。当多个任务会写入同一输出路径时，引擎会在计划阶段以 `SCI-AGG-RACE` 预检警告标记，并建议 `expand_inputs`；无需先试运行或运行，`oxo-flow
    validate` 就会报告相同警告。

建议的 `-j 2` 由机器 CPU 线程数除以工作流最大逐规则线程声明得出（10 / 4 → 2，向下取整）—— 运行更多作业会使 CPU 超额订阅。如果规则主要受 I/O 限制，可以提高该值。

!!! note "列表顺序反映并行层级"
    `fastp_trim` 和 `fastqc_raw` 相邻列出，因为它们独立，并将在同一 DAG 层级**并行**运行。同层规则按字母排序；`fastqc_trimmed` 等待 `fastp_trim`，`multiqc` 等待全部三者。

---

## 7. 可视化 DAG {#7-visualize-the-dag}

```bash
oxo-flow graph qc-pipeline.oxoflow
```

---

## 8. 并行运行 {#8-run-with-parallel-execution}

```bash
oxo-flow run qc-pipeline.oxoflow -j 2
```

`-j 2` 允许最多 2 个作业并发运行 —— 与试运行建议一致（机器线程 ÷ 逐规则线程）。oxo-flow 将四个独立第 0 层任务（两个 `fastp_trim`、两个 `fastqc_raw`）每次执行两个，然后是两个 `fastqc_trimmed` 任务，最后是单个 `multiqc` 任务（它重新扫描整个 `results/` 树，因此报告覆盖两个样本）。

!!! note "质控数值本身没有意义"
    reads 是人工合成的 60 bp 序列，因此 FastQC/fastp 能完成运行，但不报告任何生物学上有用的信息 —— 本教程目标是端到端执行流水线，而非真实质控。将 `sample_pattern` 指向真实 FASTQ（或放入 `raw_data/` 后重新运行），即可获得有意义的指标。

---

## 涉及的关键概念 {#key-concepts-covered}

| 概念 | 在哪里看到 |
|---|---|
| **工作流元数据** | 包含名称、版本、描述的 `[workflow]` 部分 |
| **配置变量** | 以 `{config.samples_dir}` 引用的 `[config]` 部分 |
| **默认值** | 应用于所有规则的 `[defaults]` 部分 |
| **逐规则覆盖** | `multiqc` 规则在 `[rules.resources]` 下设置 `threads = 2`，取代 `[defaults] threads = 4` |
| **环境规范** | `environment = { conda = "envs/qc.yaml" }` |
| **通配符模式** | 文件路径中的 `{sample}` |
| **样本自动发现** | `[workflow]` 中的 `sample_pattern = "raw_data/{sample}_R1.fastq.gz"` |
| **多行 shell** | 使用 `"""` 的三引号字符串 |
| **自动依赖** | 跨规则输入/输出匹配（本教程所有边） |
| **显式依赖** | `depends_on` 字段 —— 信息框中作为无输出规则的替代方案展示 |

---

## 下一步 {#next-steps}

- [变异检测流水线](./variant-calling.md) —— 构建完整 NGS 分析工作流
- [环境管理](./environment-management.md) —— 使用 docker、singularity 等
- [创建工作流](../how-to/create-workflow.md) —— `.oxoflow` 编写参考
