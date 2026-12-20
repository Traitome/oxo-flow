# 通配符 {#wildcards}






!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/wildcards/)

通配符是 oxo-flow 实现动态、基于模式的流水线定义的机制。您无需为每个样本编写单独规则，只需定义一个带 `{wildcard}` 占位符的规则，oxo-flow 会将其展开为多个具体任务。

---

## 模式语法 {#pattern-syntax}

通配符由包含名称的花括号 `{}` 表示（例如 `{sample}`）。

```toml
[workflow]
name = "align-pipeline"
sample_pattern = "raw/{sample}.fastq.gz"

[[rules]]
name = "align"
input = ["raw/{sample}.fastq.gz"]
output = ["aligned/{sample}.bam"]
shell = "bwa mem ref.fa {input} > {output}"
```

本例中，`{sample}` 是通配符。oxo-flow 加载工作流时，`sample_pattern` 扫描文件系统寻找匹配文件，提取匹配部分作为 `sample` 值，并为每个发现的样本生成一个 `align` 任务。

相同的 `{...}` 语法驱动**三种不同机制**，效果差异很大——[规则级扇出、输入级扇入](#fan-out-vs-fan-in)和普通值替换。在编写首个多样本工作流前阅读该节，可避免最常见的通配符错误。

---

## 展开来源 {#expansion-sources}

oxo-flow 从三个主要来源确定通配符值：

### 1. 文件发现（自动） {#1-file-discovery-automatic}

设置 [`[workflow] sample_pattern`](./workflow-format.md#auto-discovery-with-sample_pattern)，在加载时扫描文件系统。oxo-flow 将发现的样本收集到 `auto-discovered` 样本组，引用 `{sample}` 的规则按每个发现样本展开一次。该组名为引擎保留——用户声明的组不能使用（参见 [sample_groups](./workflow-format.md#sample_groups-multi-sample-cohorts)）。

- **示例**：`raw/` 包含 `S1.fastq.gz` 和 `S2.fastq.gz`。
- **模式**：`sample_pattern = "raw/{sample}.fastq.gz"`
- **值**：`sample` 变为 `["S1", "S2"]`。

### 2. 实验-对照样本对（`[[pairs]]`） {#2-experiment-control-pairs-pairs}

对于体细胞变异检测和比较分析，可在 `[[pairs]]` 节定义样本对。

```toml
[[pairs]]
pair_id = "CASE_001"
experiment = "TUMOR_01"
control = "NORMAL_01"
```

任何引用 `{pair_id}`、`{experiment}` 或 `{control}` 的规则按每个定义的样本对展开一次。

!!! warning "把样本对当作区域：`--samples` 会将其丢弃"
    `[[pairs]]` 条目的 `experiment`/`control` **不是**样本名时（例如基因组区域：`pair_id = "chr1-1000-2000"`），仍会被用于选择样本的 `--samples` 过滤。`--samples first:1` 只保留真实样本，因此所有区域样本对都被丢弃——随后引用 `{pair_id}` 的规则失去扇出来源。计划阶段 oxo-flow 会记录警告并点名每条此类规则（“reference a pair wildcard ... but no [[pairs]] entries remain after filtering”）；否则规则会作为未展开模板执行，并在运行时通配符检查中失败，给出的建议与病因不符。如果工作流将样本对用作区域，请避免 `--samples` 过滤（或重构为 `[[values]]`），也不要把样本对衍生的 `{config.samples_list}` 喂给构建文件路径的 shell——区域名会进入合并列表，由其生成的路径永远不会被生成（见下文）。

### 3. 样本组（`[[sample_groups]]`） {#3-sample-groups-sample_groups}

对于队列研究，在 `[[sample_groups]]` 中定义样本组。

```toml
[[sample_groups]]
name = "control"
samples = ["C1", "C2", "C3"]
```

任何引用 `{group}` 或 `{sample}` 的规则按每个（组、样本）组合展开。

---

## 扇出与扇入 {#fan-out-vs-fan-in}

编写多样本工作流时最重要的概念：**通配符的位置决定引擎是克隆规则，还是仅填充输入列表。**

### 规则级扇出：`{sample}` 克隆规则 {#rule-level-fan-out-sample-clones-the-rule}

如果 `{sample}`（或 `{group}`，或 `{experiment}` 等样本对通配符）出现在规则的 `input`、`output`、`shell`、`when` 或 `output_pattern` 中，oxo-flow 会**按每个值克隆整个规则一次**；在每个克隆内，该值也会替换到 `log`、`script` 和钩子字段（`pre_exec` / `on_success` / `on_failure`）：

```toml
[[rules]]
name = "fastqc"
input = ["raw/{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
```

对于样本 `S1` 和 `S2`，这变成**两个任务**，每样本一个。每个展开规则名包含组和样本（`{rule}_{group}_{sample}`——参见[规则名展开](#rule-name-expansion)）：样本来自 `sample_pattern` 发现时为 `fastqc_auto-discovered_S1`（处理 `S1`）和 `fastqc_auto-discovered_S2`（处理 `S2`）；样本通过 `[[sample_groups]]` 声明时为 `fastqc_<group>_S1` / `fastqc_<group>_S2`。这正是逐样本步骤所需——一份定义，N 个任务。

`script` 和钩子字段按克隆替换，但本身绝不触发扇出：仅出现在这些字段中的通配符使规则保持为单任务（且 `script` 内 `${sample}` 形式的 shell 变量拼写绝不视为通配符）。

### 输入级扇入：`expand_inputs` 填充输入列表 {#input-level-fan-in-expand_inputs-fills-the-input-list}

`CombineGVCFs` 等汇集步骤恰恰相反：它必须**运行一次**，输入列表包含**所有**逐样本文件。写成

```toml
[[rules]]
name = "combine_gvcfs"
input = ["variants/{sample}.g.vcf.gz"]   # WRONG — see below
output = ["variants/cohort.g.vcf.gz"]
```

并不能实现。由于 `{sample}` 出现在规则路径中，规则本身会按每样本克隆一次：三个独立的 `combine_gvcfs_*` 任务，各自仅合并一个 GVCF，却都写入同一个 `cohort.g.vcf.gz`。正确做法是保持规则不克隆，让 [`expand_inputs`](#gathering-inputs-with-expand_inputs) 填充输入列表：

```toml
[[rules]]
name = "combine_gvcfs"
input = []
expand_inputs = [
  { pattern = "variants/{sample}.g.vcf.gz", variables = { sample = "config.samples_list" } }
]
output = ["variants/cohort.g.vcf.gz"]
```

`combine_gvcfs` 保持为**一个任务**，其输入列表展开为 `variants/S1.g.vcf.gz`、`variants/S2.g.vcf.gz`……并且由于展开发生在构建 DAG 之前，这些输入会与生成它们的逐样本规则相连。

### 普通替换：`{config.x}` 仅替换文本 {#plain-substitution-configx-replaces-text-only}

任意路径中的 `{config.x}` 均替换为 `[config]` 中 `x` 的值——单次文本替换。它从不克隆规则，也从不拆分列表；路径中的 `{config.samples_list}` 会把逗号连接的样本列表字面插入一个路径。需要迭代列表时请使用 `expand_inputs`。

| 机制 | 位置 | 效果 | 用途 |
|---|---|---|---|
| `{sample}` / `{group}` / 样本对通配符 | `input`、`output`、`shell`、`when` 或 `output_pattern` 中 | 按值克隆规则（扇出）；每克隆值替换到 `log`、`script` 和钩子 | 逐样本步骤 |
| `expand_inputs` | 规则字段 | 将展开路径追加至 `input`（扇入） | 汇集 / 合并步骤 |
| `{config.x}` | 任意路径或 shell | 单值文本替换 | 复用配置值 |

---

## 内置占位符 {#built-in-placeholders}

内置占位符虽使用相同 `{}` 语法，但**不是**通配符；它们是由引擎管理的特殊变量：

| 占位符 | 展开为 |
|---|---|
| `{input}` | 所有输入文件组成的空格分隔列表 |
| `{input[N]}` | 第 N 个输入文件（从 0 开始） |
| `{input.name}` | 规则 `input` 映射中 `name` 条目的值（`input = { name = "..." }` → `{input.name}`）；任意键均可：`input = { reads = "..." }` → `{input.reads}` |
| `{output}` | 所有输出文件组成的空格分隔列表 |
| `{output[N]}` | 第 N 个输出文件（从 0 开始） |
| `{output.name}` | 规则 `output` 映射中 `name` 条目的值（`output = { name = "..." }` → `{output.name}`）；任意键均可：`output = { bam = "..." }` → `{output.bam}` |
| `{threads}` | 分配给此规则的线程数 |
| `{memory}` | 分配给此规则的内存 |
| `{effective_threads}` | 声明线程数限制在机器 CPU 数以内——面向工具的并发数。当声明值是 HPC 规模标签时，用于 `--threads`/`-t` 等标志（例如规则声明 `threads = 12`，在 4 核机器上渲染为 `4`）。未设置线程时渲染为 `1` |
| `{effective_memory_mb}` | 声明内存限制在机器总内存以内，以整数 MB 表示——面向工具的堆预算。用于 JVM 标志（`-Xmx{effective_memory_mb}m`、`-Xms…`），使工具按机器规模调整自身，而非因硬编码 HPC 值（`-Xmx29491M` 一类）而 OOM。未设置内存时渲染为机器全部内存 |
| `{log}` | 规则 `log` 字段的路径（每个实例通配符——`{sample}`、`{pair_id}`、`{assembler}`……以及 `{config.x}`——均按实例展开；本地和集群后端都会自动创建父目录） |
| `{config.*}` | `[config]` 节中的值（普通值、声明默认值或 CLI 覆盖值） |
| `{meta.<column>}` | `[[sample_groups]]` shell 命令中的样本组元数据列——组元数据时与 `{wildcard.<column>}` 同值（参见[规范占位符表](workflow-format.md#grouping-by-metadata-column)） |
| `{wildcard.*}` | 按与 `when` 条件相同语法得到的逐实例绑定——样本组 `metadata` 键（如 `{wildcard.umi1_pattern}`）和展开键。未绑定键渲染为字面花括号标记 |

---

## 多通配符与笛卡尔积 {#multiple-wildcards-cartesian-product}

如果模式包含多个带显式值列表的通配符，oxo-flow 生成所有值的**笛卡尔积**——这与 [`expand_inputs`](#gathering-inputs-with-expand_inputs) 字段使用的语义相同。

- **模式**：`results/{sample}_R{read}.txt`
- **值**：`sample=["A", "B"]`，`read=["1", "2"]`
- **任务**：
    - `results/A_R1.txt`
    - `results/A_R2.txt`
    - `results/B_R1.txt`
    - `results/B_R2.txt`

---

## 使用 `expand_inputs` 汇集输入 {#gathering-inputs-with-expand_inputs}

`expand_inputs` 是规则级展开规格列表。每个规格将其 `pattern` 中的 `{variables}` 绑定到值，并把生成的路径追加到规则 `input` 列表（位于静态输入之后）。规则本身**不**克隆——这就是上文描述的扇入机制。

### 变量绑定 {#variable-bindings}

`variables` 将每个占位符名映射为三种形式之一：

| 形式 | 示例 | 解析为 |
|---|---|---|
| 配置引用 | `{ sample = "config.samples_list" }` | `[config]` 中 `samples_list` 的值——TOML 数组，或被拆分逗号连接字符串 |
| 内联列表 | `{ chr = "[\"1\", \"2\"]" }` | 字面值 `1`、`2` |
| 单个字面值 | `{ ref = "GRCh38" }` | 单值：`GRCh38` |

### `config.samples_list` 由引擎注入 {#configsamples_list-is-engine-injected}

工作流定义 `sample_pattern`、`[[pairs]]` 或 `[[sample_groups]]` 时，oxo-flow 在展开前将发现的每个样本合并到 `config.samples_list`（排序、去重、逗号连接的字符串）。**这包括 `[[pairs]]` 成员**——样本对的 `experiment`/`control` 名称也计为样本，使仅含样本对的工作流可以按 `{config.samples_list}` 扇出。如果样本对是区域或基因 ID 而非样本，这些名称也会进入列表：迭代 `{config.samples_list}` 构建路径的 shell 会引用任何规则都不会生成的文件。只有列表中的每个名称都对应真实逐样本输出时，才应引用 `{config.samples_list}`。在 `expand_inputs` 中引用它意味着汇集步骤始终恰好收集逐样本规则的输出——**无需维护第二份样本列表**：

```toml
[[sample_groups]]
name = "cohort"
samples = ["NA12878", "NA12879", "NA12880"]

[[rules]]
name = "combine_gvcfs"
input = []
expand_inputs = [
  { pattern = "variants/{sample}.g.vcf.gz", variables = { sample = "config.samples_list" } }
]
output = ["variants/cohort.g.vcf.gz"]
```

展开与逐样本规则克隆在同一次处理中进行——先物化逐样本规则，再针对注入的 `samples_list` 解析 `expand_inputs`——因此展开输入参与普通输入→输出依赖推断，汇集规则从每个生产者获得边。（完整端到端示例见 [WGS 生殖系示例](../gallery/wgs-germline.md)。）

完整字段参考：工作流格式参考中的 [Expand Inputs](./workflow-format.md#expand-inputs)。

---

## 通配符约束（正则） {#wildcard-constraints-regex}

可在顶层 `[wildcard_constraints]` 节使用正则表达式限制通配符匹配内容。这有助于防止通配符跨越目录边界，或确保特定命名规范。

```toml
[workflow]
name = "constrained-pipeline"

[wildcard_constraints]
sample = "[A-Z0-9]+"
read = "[12]"
```

从文件系统发现的值不符合约束时会被忽略。

约束模式必须为有效 Rust `regex` 语法。工作流的 `[wildcard_constraints]` 含无法编译的模式（如不可能的范围 `[z-a]+`）时，解析立即以配置错误失败；`validate` 诊断 [E020](./glossary.md#diagnostic-codes) 对程序化构造的配置覆盖同一条件，并复用引擎共享编译助手，使错误文本与运行时版本逐字节相同。

内联约束不属于引擎语法：类似 `data/{sample:[A-Z]+}.txt` 的 Snakemake 风格模式会被 `validate` 诊断 [E021](./glossary.md#diagnostic-codes) 预先拒绝。引擎通配符语法仅为 `{name}`——带 `:` 的花括号组绝不解析为通配符，因此会保持字面花括号文本，工具在看似有效的路径上失败。请将模式声明为普通 `{sample}` 通配符，并把正则放入 `[wildcard_constraints]`。

### 安全默认字符集 {#safe-default-character-set}

由于通配符值会被替换进 shell 命令字符串，**未**声明约束的通配符只能携带匹配 `[A-Za-z0-9._/-]+` 的值（字母、数字、点、下划线、连字符、路径分隔符）。集合外的值在任何 shell 运行前导致验证失败。直接命令替换（`$(` 和反引号）被无条件拒绝——包括受约束通配符和 `OXO_FLOW_UNSAFE_WILDCARDS=1` 模式。安全默认字符集检查对所有非 `config.*` 值运行，不论是否声明约束或处于不安全模式；渲染命令还会针对每个实例自身的通配符绑定额外检查，因此展开时固化的值也受覆盖。

如果数据确实需要其他字符，请为该通配符声明显式 `[wildcard_constraints]` 条目，或导出 `OXO_FLOW_UNSAFE_WILDCARDS=1` 放松进程的字符集层（记录一次性警告；替换底线仍强制执行）。

工作流编写的 `{config.*}` 默认值被有意排除在通配符层之外：工作流作者已控制命令 shell。CLI 和 API `config_overrides` 跨越不同信任边界，共享覆盖验证器会在规划任何规则前拒绝 shell 元字符（`$`、反引号、`;`、`|`、`&`、`<`、`>`、`\`、`#`，以及换行和制表符等控制字符）。接受的值仍通过占位符替换进入 shell 命令文本，因此引号和空格可能改变参数边界或被当作 shell 语法；需要字面参数时应在编写的命令中加引号，并注意这不会使嵌入的引号字符本身变为字面量。剩余风险是参数边界/通配展开变化，而非任意命令执行。

---

## 规则名展开 {#rule-name-expansion}

规则由通配符展开时，其在 DAG 中的唯一名会加入通配符值以避免冲突：

- **样本/组通配符**：`align` → `align_control_S1`——每个（组、样本）组合一个展开规则
- **`--samples` 覆盖**：过滤未声明 `[[sample_groups]]` 的工作流时，选择会折叠为名为 `samples` 的单一隐式组，因此 `align` → `align_samples_S1`（`[workflow]` 中没有扁平的 `samples` 键；隐式组由 `--samples` 覆盖产生）
- **样本对**：`mutect2` → `mutect2_CASE_001`

---

## 进阶：`transform` 运算符 {#advanced-the-transform-operator}

对于需要拆分数据、并行处理块再合并的复杂 scatter-gather 模式，请使用 [`transform`](./workflow-format.md#transform-unified-scatter-gather-operator) 运算符。相比基本模式匹配，它对通配符的生成和聚合提供更多控制。

---

## 最佳实践 {#best-practices}

1. **保持具体**：使用 `.fastq.gz` 等后缀，而非仅用 `{sample}.*`，避免匹配非预期文件。
2. **使用约束**：使用 `wildcard_constraints` 保护流水线，防止格式错误的文件名。
3. **用 Dry-run 检查**：大规模执行前始终运行 `oxo-flow dry-run`，查看通配符如何展开。
