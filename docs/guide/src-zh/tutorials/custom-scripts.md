# 编写自定义脚本 {#writing-custom-scripts}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/tutorials/custom-scripts/)

本教程介绍如何从运行标准 shell 命令过渡到在 oxo-flow 中编写更复杂的逻辑。处理生物信息学数据时，单条 shell 命令往往不够，此时需要将 Python、R 或 Bash 脚本嵌入工作流。

---

## `script` 指令 {#the-script-directive}

规则可以不使用 `shell` 命令，而是声明指向外部脚本文件的 `script` 字段。解释器根据文件扩展名自动检测，脚本在规则声明的环境内运行。

---

## 完整示例 {#a-complete-example}

下面是可运行的两步流水线，每步都是一个 Python 脚本。每条规则都声明 `input` 和 `output` 数组 —— 它们将基于脚本的规则连接到 DAG。

### 1. 工作流（`count.oxoflow`） {#1-the-workflow-countoxoflow}

```toml
[workflow]
name = "count-reads"
version = "0.1.0"

[config]
sample = "SAMPLE_01"

[[rules]]
name = "count"
input = ["raw/{config.sample}.fastq"]
output = ["counts/{config.sample}.count.txt"]
script = "scripts/count_reads.py {input[0]} --min-quality {params.min_q} -o {output[0]}"

[rules.params]
min_q = 20   # ← defines {params.min_q} used above

[rules.environment]
conda = "envs/py.yaml"

[[rules]]
name = "summarize"
input = ["counts/{config.sample}.count.txt"]   # ← consumes count's output: DAG edge
output = ["reports/{config.sample}.summary.txt"]
script = "scripts/summarize.py {input[0]} -o {output[0]}"

[rules.environment]
conda = "envs/py.yaml"
```

`summarize` 自动依赖 `count`：其 `input` 与 `count` 的 `output` 匹配，因此 DAG 引擎推断出这条依赖边，无需显式声明。

### 2. 环境文件 {#2-the-environment-file}

两条规则都声明 `environment = { conda = "envs/py.yaml" }`，因此先创建该文件 —— 否则 conda 设置步骤会以 `EnvironmentFileNotFound: 'envs/py.yaml' file not found` 失败（错误输出中会给出 YAML 文件未找到提示）：

```yaml
# envs/py.yaml
name: py
channels:
  - conda-forge
dependencies:
  - python=3.12
```

环境在首次 `run` 时通过 `conda env create -f` 创建，该命令总是会查询 Anaconda 默认通道。较新的 Anaconda conda 版本（26.1+）在你接受其服务条款之前会拒绝执行，即使 YAML 只列出 `conda-forge`；`oxo-flow` 会为此类失败追加包含接受命令的 `Hint:` 提示。请接受一次 ToS 或使用 Miniforge3——参见 [Conda 环境创建失败并报 Anaconda 服务条款（ToS）错误](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)。

### 3. 脚本 {#3-the-scripts}

`scripts/count_reads.py`：

```python
#!/usr/bin/env python3
"""Count reads above a minimum quality threshold."""
import argparse

parser = argparse.ArgumentParser()
parser.add_argument("fastq", help="input FASTQ file")
parser.add_argument("--min-quality", type=int, default=20)
parser.add_argument("-o", dest="out", required=True, help="output file")
args = parser.parse_args()

count = 0
with open(args.fastq) as f:
    for line in f:
        if line.startswith("@"):
            count += 1

with open(args.out, "w") as f:
    f.write(f"{count}\n")
print(f"counted {count} reads")
```

`scripts/summarize.py`：

```python
#!/usr/bin/env python3
"""Turn a count file into a one-line summary."""
import argparse

parser = argparse.ArgumentParser()
parser.add_argument("count_file", help="input count file")
parser.add_argument("-o", dest="out", required=True, help="output file")
args = parser.parse_args()

with open(args.count_file) as f:
    n = f.read().strip()

with open(args.out, "w") as f:
    f.write(f"total reads: {n}\n")
print(f"wrote summary: {n} reads")
```

### 4. 运行 {#4-run-it}

创建一个小型 FASTQ 文件，然后运行流水线：

```bash
mkdir -p raw
printf '@read1\nACGTACGT\n+\nIIIIIIII\n@read2\nTGCATGCA\n+\nIIIIIIII\n' > raw/SAMPLE_01.fastq

oxo-flow run count.oxoflow
# ✓ count (0.1s)
# ✓ summarize (0.1s)
cat reports/SAMPLE_01.summary.txt
```

---

## `{params.*}` 如何工作 {#how-params-works}

`{params.<key>}` 占位符引用规则的 `[rules.params]` 表。这个表只作用于**单条规则**，不同于全局的 `{config.*}`：

```toml
[rules.params]
min_q = 20            # integer → "20"
genome = "hg38"       # string
```

```bash
script = "analyze.py --min-quality {params.min_q} --genome {params.genome} {input[0]}"
# Expands to: analyze.py --min-quality 20 --genome hg38 raw/SAMPLE_01.fastq
```

| 占位符 | 作用域 | 定义位置 |
|-------------|-------|-----------|
| `{params.<key>}` | 单条规则 | `[rules.params]` |
| `{config.<key>}` | 整个工作流 | `[config]` |
| `{input[N]}` / `{input}` | 单条规则 | `input` 数组 |
| `{output[N]}` / `{output}` | 单条规则 | `output` 数组 |
| `{threads}` / `{memory}` | 单条规则 | `threads` / `memory` 字段 |

所有占位符都会在脚本启动**之前**展开。因此，脚本本身不会看到 `{...}` 语法，而是在命令行参数中接收具体值。

---

## 脚本编辑与重新执行 {#script-edits-and-re-execution}

脚本文件是规则身份的一部分。引擎会对声明的 `script` 路径**和**文件内容计算指纹，因此下次运行能够检测到编辑。
原地编辑脚本会重新执行使用它的规则；脚本未变时已完成规则可复用（`run` 报告规则定义已变更，而不是 `already completed`）。同一内容摘要也由工作流锁固定 —— 编辑会导致 `oxo-flow lock --check` 和 `run --locked` 报 `LOCK-008`，直到重新生成锁。

你**无需**为此将脚本列入规则 `input` 数组。`input` 表示规则消费的**数据**；脚本是执行代码，上述内容指纹已经覆盖它。

`validate` 还会拒绝计划时不存在的 `script` 文件（错误 `E025`，路径相对于工作流目录解析）；`lint` 将同一情况报告为警告 `W045`。声明可以采用解释器引导形式（`script = "python scripts/gen.py"`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`），包括带路径和版本后缀的解释器名称（`/usr/bin/python3`、`python3.11`）。指纹、锁和存在性检查都跟随脚本参数，而非解释器令牌。执行时，解释器引导形式运行声明的解释器；若有显式 `interpreter` 覆盖，即使无法识别脚本文件，该覆盖也会替换声明的解释器令牌 —— 例如 `python -m module`、动态路径、内联代码。捆绑标志的 `env -S` 拆分字符串令牌保持原样，以免丢失标志。脚本路径锚定到工作流目录；解释器令牌和参数绝不会被当作脚本路径。没有可识别脚本文件的形式（`python -m module`、内联 `bash -c 'inline'`）按原样作为 shell 命令运行。

对于这些静态检查，独立值解释器标志（`python -X utf8`、`bash -o pipefail`、`perl -I lib`、`julia --threads auto`、`ruby --dump insns`、`Rscript --encoding UTF-8`、`bash --rcfile file`、`env -u NAME`）会被消耗；普通 `R` 的 `--file=FILE`/`-f FILE` 指定脚本本身（`Rscript` 不支持这两种形式，但其空格分隔的 `--file FILE` 会将 `FILE` 留作位置脚本）。Julia 的 `--project`、`--optimize`、`--debug-info` 和 `--min-optlevel` 只接受附着值；独立标志会将下一令牌保留为脚本（`julia --project scripts/x.jl`），而短选项 `-O`/`-g` 需要级别参数（`-O2`/`-O 2`、`-g1`/`-g 1`；`julia -O scripts/x.jl` 会将路径当作级别消耗）。内联代码和模块形式（`bash -c`/`-lc`、`python -c`/`-Bc`/`-m`、`julia -m`/`--module`、`perl -e`/`-ne`）没有脚本文件；选择内联代码或模块的 `env -S` 拆分字符串（`'python3 -m pkg'`、`'bash -c ...'`）属于无脚本形式（拆分字符串本身嵌入的脚本不检查）。首令牌共享解释器基名的路径限定形式（`scripts/R`、`scripts/env`）视为裸脚本路径，除非其路径看起来像解释器位置（包含 `bin`/`shims` 组件或 `/opt` 路径）。由 shell 展开的令牌（`$PWD/…`、`~/…`、`$VAR`、反引号、未加引号的通配符）以及无可识别脚本文件的形式（`python -m module`）交给 shell —— 不报存在性错误，不生成内容标签，不锁定；加引号或转义的字面量路径（包括空格和括号）作为单个单词解析，并像静态路径一样检查/固定（`$`、反引号和 `{...}` 占位符即使位于引号内仍保持动态）。通配符和 `{config.*}` 在运行指纹计算前按实例展开，因此每个展开后的脚本文件都会进行内容检查；只有 `validate`/`lint` 所见原始声明和工作流锁无法静态解析通配符。

---

## 向脚本传递文件 {#passing-files-to-scripts}

脚本以普通命令行参数接收文件路径。请在 `script` 字符串中使用 `{input[N]}` / `{output[N]}` 占位符：

```toml
script = "scripts/align_stats.py {input[0]} --bam-out {output[0]} --threads {threads}"
```

对于偏好 stdin/stdout 流的脚本，改用 `shell` 包装：

```toml
shell = "samtools view -h {input[0]} | python scripts/filter.py > {output[0]}"
```

---

## 解释器检测 {#interpreter-detection}

对于裸脚本路径，解释器按以下顺序自动检测。解释器引导声明使用自身的解释器令牌；显式 `interpreter` 字段会替换该令牌，但捆绑标志的 `env -S` 拆分字符串令牌保持原样：

1. 规则上的**显式 `interpreter` 字段**
2. 工作流元数据中的**自定义 `[workflow.interpreter_map]`**。每个映射值都像显式 `interpreter` 一样在工作流加载时验证路径（参见[解释器路径验证](../reference/workflow-format.md#interpreter-detection)）。
3. 基于文件扩展名的**内建默认值**：

| 扩展名 | 解释器 |
|-----------|-------------|
| `.py` / `.py3` | `python` / `python3` |
| `.R` / `.r` | `Rscript` |
| `.sh` / `.bash` | `bash` |
| `.jl` | `julia` |
| `.pl` | `perl` |
| `.rb` | `ruby` |
| `.qmd` / `.Rmd` | `quarto render` |
| `.ipynb` | `jupyter nbconvert --to notebook --execute` |
| `.smk` | `snakemake` |
| `.nextflow` | `nextflow run` |
| `.wdl` | `miniwdl run` |

---

## 组合 `shell` 和 `script` {#combining-shell-and-script}

同时声明两者时，先运行 `shell`，再运行 `script`：

```toml
[[rules]]
name = "qc_and_report"
shell = "mkdir -p results/"
script = "scripts/qc_report.R {input[0]} results/"
```

输出在**两者都**完成后验证。

---

## 脚本与 Shell 命令 {#scripts-vs-shell-commands}

| | `shell` | `script` |
|---|---|---|
| 最适合 | 短命令、单行命令、管道 | 多步逻辑、复杂程序 |
| 语言 | 任意 shell（bash、sh） | 任何有解释器的语言 |
| 解释器 | shell 自身 | 根据扩展名、`interpreter` 字段或 `[workflow.interpreter_map]` 自动检测；解释器引导的 `script` 声明使用自身解释器令牌，除非被覆盖 |
| 依赖跟踪 | 相同 | 相同 |
| 输出验证 | 相同 —— 完成后声明的输出必须存在 | 相同 |

---

## 另请参阅 {#see-also}

- [脚本执行（工作流格式）](../reference/workflow-format.md#script-execution-script) —— `script` 字段完整参考
- [自定义解释器（`interpreter_map`）](../reference/workflow-format.md#custom-interpreters-interpreter_map) —— 扩展名到解释器的映射
- [命令参考](../commands/run.md) —— 运行工作流
