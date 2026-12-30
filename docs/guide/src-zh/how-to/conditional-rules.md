# 使用 `when` 进行条件规则执行 {#conditional-rule-execution-with-when}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/conditional-rules/)

本指南介绍如何使用 `when` 字段根据配置值跳过规则。

## 问题 {#problem}

单条流水线经常需要适应不同输入：WGS 与 WES 测序模式、可选注释步骤，或依赖覆盖度阈值的分析路径。没有条件语法，只能提供多个流水线文件，或依赖掩盖工作流结构的 shell 级 `if` 语句。

## 解决方案：`when` 表达式 {#solution-when-expressions}

为任意规则添加 `when` 字段。表达式在执行时针对 `[config]` 部分求值。当 `when` 求值为 `false` 时，规则**不会从 DAG 移除** —— 它留在图中，但**在执行时跳过**（运行输出报告为 `Skipped`），因此不会生成输出。

```toml
[[rules]]
name  = "fastqc"
when  = "config.run_qc"
input = ["raw/sample_R1.fq.gz"]
output = ["qc/sample_fastqc.html"]
shell = "fastqc {input[0]} -o qc/"
```

## 表达式语法 {#expression-syntax}

### 简单真值 {#simple-truthiness}

```toml
when = "config.run_qc"        # true if truthy: boolean true, non-zero number, or non-empty string other than "false"/"0"
when = "!config.skip_step"    # true if skip_step is falsy
```

### 比较 {#comparisons}

```toml
when = 'config.mode == "WGS"'          # string equality
when = 'config.mode != "WES"'          # string inequality
when = "config.min_coverage >= 20"     # numeric (>=, >, <=, <)
when = "config.threads == 8"           # numeric equality
```

### 布尔相等 {#boolean-equality}

```toml
when = "config.run_annotation == true"
when = "config.dry_run == false"
```

### 文件存在性 {#file-existence}

```toml
when = 'file_exists("panel_of_controls.vcf.gz")'
```

相对路径相对于**工作流根目录**（工作流文件所在目录）解析 —— 与其他引擎路径使用相同根目录 —— 因此无论从哪个目录启动 `oxo-flow`，门禁读取结果都相同。绝对路径原样传递。

### 数据依赖门禁（运行时函数） {#data-dependent-gates-runtime-functions}

`when` 还可以检查同一次运行中先前生成的文件 —— 门禁因此变为数据依赖。`when` 字符串可使用七个只读函数：

| 函数 | 读取 | 返回 |
|---|---|---|
| `len(value)` | 配置/通配符值或带引号字符串字面量 | 条目数、字符数或键数 |
| `reads_count(path)` | FASTQ（纯文本或 `.gz`） | 记录数（行数 ÷ 4，截断） |
| `wc_lines(path)` | 任意文本文件（纯文本或 `.gz`） | 解压后内容的行数 |
| `file_size(path)` | 任意文件 | 字节大小 |
| `regex_extract(path, pattern, group?)` | 任意文本文件 | 从首个正则匹配解析出的数字，可为整数或小数（如 `92.7`）（group 默认 0 = 整个匹配；捕获文本必须是数字） |
| `json_value(path, field)` | JSON 文件（纯文本或 `.gz`） | `field` 处的数字，各层级以斜杠分隔：`auc`、`summary/after_filtering/total_reads`、`samples/0/depth`（[详情](../reference/workflow-format.md#data-dependent-when-gates)） |
| `file_exists(path)` | — | 真值探测 —— 仅路径存在时为 `true`（不要写 `== 1`） |

```toml
[[rules]]
name  = "downsample_qc"
when  = "reads_count('trimmed/{sample}.fq.gz') > config.min_reads"
input = ["trimmed/{sample}.fq.gz"]
output = ["qc/downsample_report.txt"]
shell = "seqkit stats {input[0]} > {output[0]}"
```

**阶段语义。** 文件相对于运行工作目录解析（绝对路径原样传递；`{sample}` 等通配符从实例上下文展开）。由于门禁引用的文件可能尚未由其生产者写入，两个阶段行为不同：

- **计划阶段**（`oxo-flow dry-run`、DAG 构建）：运行时函数原子若文件缺失 —— 或文件是本次运行输出但仍保留上次运行的陈旧值 —— 会使整个门禁延迟：求值为 `true`，规则保留在计划中，留待执行时再次判断。延迟通过 `!`、`&&`、`||` 和括号传播（三值逻辑），因此否定或链式门禁绝不会仅因文件未就绪而在计划阶段被裁剪。
- **执行阶段**：文件缺失或不可读使条件求值为 `false`（失败关闭）—— 无法统计要求内容的门禁不会运行规则。
- **集群提交（`run --profile`）：** 当规则声明的依赖已结束且即将提交时，在提交主机执行相同的执行时检查（issue #1627）。运行时 false 门禁记录为 `Skipped`（`condition evaluated to false`），不创建调度作业，其依赖者按本地运行相同方式释放。求值器 panic 记录为 `Failed`（退出 `-1`，无 `when` 判定），依赖者保持阻塞；求值被中断记录为 `Cancelled`，对运行结果计为失败规则。必需失败或取消遵循快速失败契约（除非 `--keep-going`，否则停止提交并取消在途作业），在仍有规则未运行时通过与已结束必需失败相同的必需失败停止错误退出。计划阶段裁剪仍首先适用，因此计划时已为 false 的门禁规则绝不会提交。请将生产者声明为上游依赖（输入/输出边或 `depends_on`），使重新检查在其完成后运行。

判定记录在检查点的 `when_verdicts` 映射中；当 `config.min_reads` 等阈值在运行间变化时，只有记录判定实际翻转的实例失效（参见“恢复与检查点”）。when-false 判定还会将规则从检查点的 `failed_rules` 集合移除 —— 被门禁关闭的规则绝不计为失败，`oxo-flow status` 将其报告在 **Skipped (when condition false)** 下（`--json` 中为 `skipped_by_when`），绝不会显示为 ✗ Failed。

**作用域限制。** 这些函数刻意限制为纯文件读取 —— 无 shell，除 `{wildcard}` 展开外无 glob，`reads_count` 假定 4 行 FASTQ 记录（BAM/CRAM 输入暂不支持 —— 需要 BGZF 解析器，而非行算术）。只有 `when` 字符串可调用它们；`shell`、`input` 和 `output` 仍不能在计划阶段读取文件系统。

### 通配符作用域条件（`wildcard.<key>`） {#wildcard-scoped-conditions-wildcardkey}

条件可以通过 `wildcard.` 前缀引用逐实例展开上下文 —— 与驱动 `{pair_id}`、`{experiment}`、`{control}`、`{sample}`、`{group}`、`[[values]]` 表名以及规则自身 `scatter.variable` 扇出的值相同：

```toml
when = "wildcard.control != ''"     # only pairs with a control sample
when = "wildcard.control == ''"     # tumor-only pairs
when = "wildcard.group == 'case' && config.min_coverage >= 20"
when = "wildcard.chr == 'chr1'"     # scatter variable (scatter.variable = "chr")
```

不匹配实例的处理方式取决于扇出类型：

- **配对 / 样本组 / `[[values]]`** — 在 DAG 构建时按每个展开组合求值；不匹配的实例绝不进入 DAG（类似 snakemake 的逐样本变形），而不是先计划再在执行时跳过。仅通过 `when` 表达配对/组作用域（路径中无 `{pair_id}`/`{sample}`）的规则仍逐组合扇出。
- **Scatter（`scatter.variable`）** — scatter 变量在配对/组/值处理之后绑定，因此 `wildcard.<scatter_var>` 谓词在该过滤期间延迟，并在计划时和执行时按每个 scatter 实例求值一次。不匹配的 scatter 实例留在 DAG 中并报告 `skip-when-condition` / 在执行时跳过，而不是在展开时被丢弃。这适用于纯 scatter 规则，也适用于同时按配对、样本组或 `[[values]]` 扇出的规则。在 `when` 中使用带点的 `wildcard.<scatter_var>` 形式（而非 `{<scatter_var>}`）。

注意：

- `control`/`normal`/`tumor` 始终存在 —— 无对照的配对将其展开为空字符串，因此 `wildcard.control != ''` 恰好区分有配对与纯肿瘤配对。
- 可选通配符（`experiment_type`、`tumor_type`）未设置时展开为空字符串。
- `config.` 条件保持执行时流程（先计划，false 时跳过）；两种作用域可通过 `&&` 组合。
- `{config.<key>}` 与 `{wildcard.<key>}` 可作为 `when` 操作数（求值器会将它们规范化为裸的 `config.<key>` / `wildcard.<key>` 形式）。在 `input_groups` 规则中，`when` 里的裸 `{sample}` 风格实例占位符会在求值前按实例固化为带引号字面量（真值位置为 `true`/`false`）；在配对/组/`[[values]]` 扇出中请使用 `wildcard.<key>` 或 `{wildcard.<key>}`。
- 未绑定通配符比较求值为 false；`oxo-flow lint` 将 `when` 中引用任何配对/组、`[[values]]` 或 scatter 变量都无法绑定的键标记为 **W027**。

**逐实例条件中的运行时文件探测与读取器（`W047`）。** 将 `wildcard.<key>`（或 `{meta.<column>}`）谓词与 `file_exists('results/reference/.long_contig.flag')` 等运行时文件原子或运行时读取器（`wc_lines`、`reads_count`、`file_size`、`regex_extract`、`json_value`）混合的逐实例条件在配对/组/`[[values]]` 扇出时仍在 DAG 构建时决定（遵循 `wildcard.`/`{meta.}` 规则）。在新工作目录上，生产者规则在运行期间写入的标志尚不存在，因此计划时判定为 false，该实例绝不进入计划。后续生产者无法重新接纳被丢弃的实例 —— 互补的 `!file_exists(...)` 可能先被计划，然后在标志存在时于运行时跳过，导致没有输出。因此 `dry-run` 和 `run` 会发出 **W047**，指明规则、引用的 `wildcard.<key>` / `{meta.<column>}` 上下文和值（结构化记录中的 `wildcard_context` / `meta_context`）、原始条件、展开后的具体缺失路径，以及任何生产者规则；`--json` 的 `plan_warnings` 中出现相同结构化警告。变通方案：计划前确保正向缺失路径存在（例如 `touch results/reference/.long_contig.flag`），安排输入使其在构建计划时存在，或将运行时文件项替换为计划阶段谓词（`config.*`、`wildcard.*`、`{meta.*}`）。非匹配通配符或配置标志的普通计划阶段裁剪保持静默 —— 只有无法确定的运行时文件原子实际导致丢弃时，W047 才会触发。规则自身的 `scatter.variable` 在该过滤之后绑定，因此 scatter 实例改为在计划时和执行时求值：不匹配的实例跳过而非被丢弃，缺失的运行时文件在计划时延迟。

极性和归属决定补救方式：只为正向极性、非待生成目标的缺失路径提供预创建建议。`!file_exists(...)` 下的缺失目标已因不存在而满足，绝不报告或建议预创建（预创建会关闭门禁）；同时依赖 `!file_exists('a.flag')` 和 `file_exists('b.flag')` 的丢弃只指明 `b.flag`。运行时读取器路径在通配符展开后记录（`counts/S1.txt`，绝不是 `counts/{sample}.txt`）。待生成输出和 `produced_by` 匹配在域值（样本组、配对、`[[values]]`、scatter）上展开的**具体实例化**输出路径，绝非原始模板：单样本 `S1` 的生产者声明 `out/{sample}.txt`，生成 `out/S1.txt`，因此陈旧或缺失的 `out/summary.txt` 属于普通路径（非待生成），不归因于该生产者。陈旧的待生成输出（磁盘存在且是本次运行的具体输出）即使在 `!(wc_lines('counts.txt') > 100)` 这类否定运行时读取器下也会报告；待生成输出路径使用非预创建措辞（`pending output path(s) not yet regenerated`，说明生产者会在运行期间重新生成），而缺失的否定 `file_exists` 或缺失的非待生成读取器路径不报告。运行中实例化的运行时 `output_pattern` 使用方使用相同警告，但措辞针对运行时（`during runtime output_pattern instantiation`），即使警告在计划后记录，`run --json` 也会携带。

**作用域与发出说明。** W047 仅在通配符或运行时 `output_pattern` 展开期间求值逐实例 `when` 时产生。非通配符规则级 `when` 不会从计划过滤（没有逐实例展开），因此在执行时求值，绝不会从计划丢弃，也不发 W047。核心使用 `tracing::warn!` 发出警告，因此任何展开通配符的命令（`validate`、`lint`、`touch`、`dry-run --samples` 等）都可能每进程打印一次 W047 行；相同警告的重复展开会去重，`dry-run --json` 和 `run --json` 提供结构化 `plan_warnings` JSON 键。规则级待生成检测（`when = "wc_lines('out/S1.txt') > 100"` 等非实例化条件）也使用具体实例输出，因此匹配原始通配符模板的未实例化名称不会被错误延迟。每次展开最多保留 100 条不同警告，并抑制完全重复项。

```toml
[workflow]
# samplesheet.csv: one row with Normal fastqs, one without
pairs_file = "samplesheet.csv"

[[rules]]
name   = "paired_mapping"
when   = "wildcard.control != ''"
input  = ["reads/{pair_id}.fq.gz"]
output = ["bam/{pair_id}.paired.bam"]
shell  = "mapper --paired {input[0]} -o {output[0]}"

[[rules]]
name   = "tumor_only_mapping"
when   = "wildcard.control == ''"
input  = ["reads/{pair_id}.fq.gz"]
output = ["bam/{pair_id}.tumor_only.bam"]
shell  = "mapper --tumor-only {input[0]} -o {output[0]}"
```

### 长度检查（`len(...)`） {#length-checks-len}

```toml
when = "len(config.gene_sets) > 0"   # list is non-empty
when = "len(config.samples) >= 2"    # at least two samples
when = "len(config.gene_sets)"       # truthy shorthand for len > 0
when = "len('a.txt') > 1"            # quoted literal: 5 characters
```

`len()` 统计数组条目、字符串字符或表键。缺失配置键长度为 0，因此 `len(config.x) == 0` 同时覆盖空列表和未定义键。注意，裸 `config.gene_sets` 即使空数组也为**true**（值存在）—— 需要以空值控制规则时使用 `len(...) > 0`。带引号字符串字面量统计字符；未加引号的类路径项不会隐式读取文件（文件数据使用 `file_size`、`wc_lines` 或 `reads_count`）。

比较阈值可以是数字（整数或小数，裸写或带引号）、数值型 `config.<key>` 值，或逐实例 `wildcard.<key>` / `{meta.<column>}` 值。非数值阈值（例如 `'few'`）失败关闭，并被 `lint` 标记为 W029；它不会中止运行——规则只是像任何其他为假的 `when` 一样被跳过。相同的阈值形式适用于 `regex_extract(...)`、`json_value(...)`、`reads_count(...)`、`wc_lines(...)` 和 `file_size(...)`。

### 逻辑运算符 {#logical-operators}

```toml
when = "config.run_qc && config.min_coverage >= 20"
when = 'config.mode == "WGS" || config.mode == "WES"'
when = '(config.run_annotation && config.min_coverage >= 20) || config.force_annotate'
```

单引号或双引号字符串参数内的括号、`&&` 和 `||` 是数据，不是表达式语法。`regex_extract(...)` 中的正则模式可以使用捕获组和分组内的转义字面量括号（`\(`、`\)`），不会混淆解析器 —— 例如 `(config.platform == 'illumina' && regex_extract('x.flagstat', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped) || ...` 会按编写分组（TOML 基本字符串 `when` 中照常将反斜杠加倍），因此无需 `\x28` 变通。

## 实际示例 {#practical-example}

```toml
[config]
sequencing_mode = "WGS"
run_qc          = true
min_coverage    = 35
target_bed      = ""

[[rules]]
name = "align"
# No `when` — always runs
input = ["raw/sample_R1.fq.gz"]
output = ["aligned/sample.bam"]
shell = "bwa mem ref.fa {input[0]} > {output[0]}"

[[rules]]
name  = "fastqc"
when  = "config.run_qc"
input = ["raw/sample_R1.fq.gz"]
output = ["qc/fastqc.html"]
shell = "fastqc {input[0]} -o qc/"

[[rules]]
name   = "wgs_coverage"
when   = 'config.sequencing_mode == "WGS"'
input  = ["aligned/sample.bam"]
output = ["qc/sample.mosdepth.summary.txt"]
shell  = "mosdepth qc/sample aligned/sample.bam"

[[rules]]
name   = "wes_coverage"
when   = 'config.sequencing_mode == "WES" && config.target_bed != ""'
input  = ["aligned/sample.bam"]
output = ["qc/sample.mosdepth.summary.txt"]
shell  = "mosdepth --by {config.target_bed} qc/sample aligned/sample.bam"

[[rules]]
name  = "annotate"
when  = "config.run_qc && config.min_coverage >= 20"
input = ["variants/sample.vcf.gz"]
output = ["annotated/sample.vcf.gz"]
shell = "vep --input_file {input[0]} --output_file {output[0]}"
```

当 `sequencing_mode = "WGS"`、`run_qc = true` 且 `min_coverage = 35` 时：

- `align` —— 运行
- `fastqc` —— 运行（`run_qc` 为 true）
- `wgs_coverage` —— 运行（`sequencing_mode == "WGS"`）
- `wes_coverage` —— **跳过**（`sequencing_mode != "WES"`）
- `annotate` —— 运行（`run_qc && min_coverage >= 20`）

## 检查哪些规则将运行 {#checking-which-rules-will-run}

使用 `oxo-flow dry-run` 预览执行计划：

```bash
oxo-flow dry-run my-pipeline.oxoflow
```

注意，试运行**会**求值 `when` 条件：条件为 false 的规则出现在计划中，标记 `[skip: when condition false]`，汇总将其计入 `will skip`。执行时相同规则被跳过，并在运行输出中报告为 `Skipped`。

## 完整示例 {#full-example}

参见 [`examples/gallery/11_conditional_workflow.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/11_conditional_workflow.oxoflow)，了解完整的 WGS/WES 自适应流水线，其中演示了多数 `when` 表达式类型（真值、字符串比较、`&&`、`>=`）。
