# 创建工作流 {#create-a-workflow}






!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/create-workflow/)

本指南介绍编写 `.oxoflow` 工作流文件的全过程，从项目脚手架到可审阅、参考规模的流水线。生产与临床合格性认定属于独立的证据门槛。

---

## 搭建新项目 {#scaffold-a-new-project}

```bash
oxo-flow init my-pipeline
cd my-pipeline
```

这会生成一个项目目录，包含起始 `.oxoflow` 文件、`envs/` 和 `scripts/` 目录、示例 `data/input.txt` 以及 `.gitignore`。

---

## 工作流文件结构 {#workflow-file-structure}

每个 `.oxoflow` 文件都是 TOML，包含四个核心顶层部分（高级用途还可使用 `[report]`、`[[sample_groups]]`、`[[pairs]]` 和 `[[include]]` 等附加部分）：

```toml
[workflow]      # Required: name
[config]        # Optional: user-defined variables
[defaults]      # Optional: default settings for all rules
[[rules]]       # Required: one or more pipeline steps
```

---

## `[workflow]` 部分 {#the-workflow-section}

```toml
[workflow]
name = "my-pipeline"
version = "1.0.0"
description = "Short description of what this pipeline does"
author = "Shixiang Wang <w_shixiang@163.com>"
```

| 字段 | 必需 | 描述 |
|---|---|---|
| `name` | 是 | 流水线名称（用于报告和日志） |
| `version` | 否 | 语义版本（默认为 `"0.1.0"`） |
| `description` | 否 | 人类可读的描述 |
| `author` | 否 | 作者名称或组织 |

---

## `[config]` 部分 {#the-config-section}

定义在工作流中引用的变量：

```toml
[config]
reference = "/data/ref/hg38.fa"
samples_dir = "raw_data"
results_dir = "results"
min_quality = "30"
```

在规则字段中通过 `{config.variable_name}` 引用：

```toml
shell = "bwa mem {config.reference} {input} > {output}"
```

---

## `[defaults]` 部分 {#the-defaults-section}

设置应用于所有规则的默认值，除非被覆盖：

```toml
[defaults]
threads = 4
memory = "8G"
environment = { conda = "envs/base.yaml" }
```

---

## 定义规则 {#defining-rules}

每个 `[[rules]]` 条目定义流水线中的一个步骤：

```toml
[[rules]]
name = "step_name"
input = ["path/to/input1.txt", "path/to/input2.txt"]
output = ["path/to/output.txt"]
environment = { conda = "envs/tools.yaml" }
shell = "my-tool --threads {threads} {input} > {output}"

[rules.resources]
threads = 8
memory = "16G"
```

### 规则字段 {#rule-fields}

| 字段 | 必需 | 类型 | 描述 |
|---|---|---|---|
| `name` | 是 | 字符串 | 唯一规则标识符 |
| `shell` | 有条件 | 字符串 | 要执行的 shell 命令；规则声明 `output` 时必须提供（可用 `script` 或 `transform` 替代） |
| `input` | 否 | 数组 | 输入文件路径（可含通配符；建议用于基于文件的依赖推断） |
| `output` | 否 | 数组 | 输出文件路径（可含通配符；建议用于检查点/恢复） |
| `environment` | 否 | 表 | 环境规范 |
| `resources` | 否 | 表 | 资源规范（线程数、内存、GPU、磁盘、时间限制） |

---

## 通配符 {#wildcards}

使用 `{name}` 语法表示动态文件模式：

```toml
[[rules]]
name = "align"
input = ["{sample}_R1.fastq.gz", "{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
shell = "bwa mem ref.fa {input} | samtools sort -o {output}"
```

oxo-flow 从可用输入文件或显式配置展开 `{sample}`。

### 内建占位符 {#built-in-placeholders}

| 占位符 | 展开为 |
|---|---|
| `{input}` | 所有输入文件组成的空格分隔列表 |
| `{output}` | 所有输出文件组成的空格分隔列表 |
| `{input[N]}` / `{output[N]}` | 第 N 个文件（从 0 开始索引）—— 见下方说明 |
| `{threads}` | 此规则的线程数 |
| `{config.*}` | `[config]` 部分中的值 |

**`{input}` 与 `{input[0]}`** —— 对单输入规则，两者展开结果相同（`{input}` 连接所有输入，`{input[0]}` 取第一个）。单文件使用简单形式，从列表选择特定文件时使用索引形式。

---

## 依赖 {#dependencies}

oxo-flow 自动推断依赖：如果规则 B 的输入与规则 A 的输出匹配，则 B 依赖 A。无需显式声明依赖。

### 依赖推断如何工作 {#how-dependency-inference-works}

构建 DAG 时，oxo-flow 检查每条规则的 `input` 和 `output` 字段，并在匹配处创建边：

```toml
[[rules]]
name = "step1"
output = ["intermediate.txt"]
shell = "echo hello > intermediate.txt"

[[rules]]
name = "step2"
input = ["intermediate.txt"]   # ← matches step1's output → step2 depends on step1
shell = "cat intermediate.txt"
```

引擎逐步执行：

1. **注册输出**：记录每条规则的 `output` 路径 —— “规则 X 生成文件 Y”
2. **匹配输入**：将每条规则的 `input` 路径与输出注册表核对
3. **创建边**：每个匹配创建一条依赖边（生产者 → 使用方）
4. **添加显式依赖**：任何 `depends_on` 条目也创建边
5. **验证**：检查结果图是否存在环

### 显式依赖与推断依赖 {#explicit-vs-inferred-dependencies}

| 机制 | 工作方式 | 使用时机 |
|---|---|---|
| **基于文件（推断）** | `input`/`output` 路径匹配 | 标准流水线步骤 —— 默认 |
| **`depends_on`（显式）** | 直接引用规则名称 | 无共享文件的排序（例如下游工具前 `mkdir`） |

**示例 —— 何时使用 `depends_on`：**

```toml
# Setup rule creates directories — no shared output files
[[rules]]
name = "setup_dirs"
shell = "mkdir -p results/qc results/aligned"
output = []  # No output files!

# Downstream rule doesn't consume setup's output, but must run after
[[rules]]
name = "align"
depends_on = ["setup_dirs"]   # ← explicit ordering, no file to match
input = ["raw/sample.fastq.gz"]
output = ["results/aligned/sample.bam"]
shell = "bwa mem ref.fa {input} > {output}"
```

**提示：** 尽可能优先使用基于文件的依赖 —— 它们使数据流显式且自我说明。只有在无法通过文件表达顺序时才使用 `depends_on`。

### 验证 DAG {#verifying-your-dag}

写好工作流后，检查依赖结构：

```bash
# See the execution order and dependency graph
oxo-flow graph workflow.oxoflow

# See just the execution plan without running
oxo-flow dry-run workflow.oxoflow

# Check for structural issues (cycles, orphans, collisions)
oxo-flow validate workflow.oxoflow
```

---

## 多行 shell 命令 {#multi-line-shell-commands}

复杂命令使用三引号字符串：

```toml
shell = """
mkdir -p results
bwa mem -t {threads} {config.reference} {input} | \
  samtools sort -@ {threads} -o {output}
samtools index {output}
"""
```

---

## 最佳实践 {#best-practices}

!!! tip "保持规则专注"
    每条规则应完成一个逻辑步骤。这使 DAG 更清晰，并允许更好的并行性。

!!! tip "使用配置变量"
    将路径和参数放在 `[config]` 中，以便无需修改规则定义即可调整。

!!! tip "锁定环境版本"
    在 conda YAML 或 Docker 标签中固定工具版本，以确保可复现性。

!!! tip "尽早验证"
    执行前运行 `oxo-flow validate`，捕获语法错误和循环依赖。

!!! tip "简单任务使用 batch"
    对于快速并行操作（例如对多个文件运行同一命令），使用 [`oxo-flow batch`](../commands/batch.md)，无需编写完整工作流：
    ```bash
    # Instead of writing a workflow, use batch for simple tasks
    oxo-flow batch "samtools flagstat {item}" *.bam -j 8
    oxo-flow batch "fastqc {item}" *.fastq.gz
    ```

---

## 完整示例 {#complete-example}

完整规范见[工作流格式](../reference/workflow-format.md)参考。
