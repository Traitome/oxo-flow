# 工作流格式 {#workflow-format}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/workflow-format/)

`.oxoflow` 文件格式是 oxo-flow 基于 TOML 的工作流定义语言。本页提供完整规范、设计理念和语法规则。


---

## 设计原则 {#design-principles}

`.oxoflow` 格式基于四项核心原则：

1.  **声明式优于命令式**——定义*应该发生什么*（输入、输出、工具），而不是*如何编排*。执行逻辑由引擎处理。
2.  **显式优于隐式**——每条依赖和环境都应清晰可见。没有隐藏的全局状态。
3.  **组合优于继承**——通过模块化 `include` 指令和规则模板复用逻辑，而不是复杂的继承层级。
4.  **默认可追溯**——格式结构直接支持生成来源证明和审计轨迹（工作流校验和、逐规则输入清单、输出哈希）。

---

## TOML 入门 {#toml-primer}

oxo-flow 使用 **TOML（Tom's Obvious, Minimal Language）**格式。如果你不熟悉 TOML，以下是 `.oxoflow` 文件使用的三个基本概念：

1.  **键值对**：`key = "value"`。字符串必须加引号。
2.  **表**：`[name]` 定义一个章节（对象/映射）。
3.  **表数组**：`[[name]]` 定义章节列表。oxo-flow 使用双方括号定义规则，因为一个工作流包含多条规则。

更多细节见 [TOML 官方规范](https://toml.io/)。

---

## 文件扩展名 {#file-extension}

工作流文件必须使用 `.oxoflow` 扩展名（例如 `qc_pipeline.oxoflow`）。

---

## 顶层结构 {#top-level-structure}

```toml
reference_dir = "..."   # Optional: base directory for auto-derived reference paths
[workflow]          # Required: metadata
[config]            # Optional: user variables (plain or declarative form)
[defaults]          # Optional: rule defaults
[report]            # Optional: report configuration
[[include]]         # Optional: include external workflow files
[[references]]      # Optional: auto-built indexes and reference data
[[rules]]           # Required: one or more rules
[types.*]           # Optional: biological type contracts referenced by rules
[[pairs]]           # Optional: experiment-control pairs
[[sample_groups]]   # Optional: multi-sample groups
[[values]]          # Optional: named value lists for parameter wildcards
[metadata]          # Optional: per-sample metadata columns ({meta.<column>})
[workflow.metadata_schema] # Optional: validated contract for the metadata table (META-*)
[resource_budget]   # Optional: resource caps (max_jobs clamps concurrency; max_threads/max_memory cap both local runs and cluster submissions; max_cost stops new dispatch at a spend cap)
[env_groups]        # Optional: named reusable environment specs
[resource_groups]   # Optional: shared resource pools (API limits, DB connections)
[wildcard_constraints] # Optional: regex patterns to constrain wildcard values
[cluster]           # Optional: HPC cluster profile (SLURM, PBS, SGE, LSF, k8s, AWS/GCP/Tencent Batch)
[[reference_db]]    # Optional: tracked reference database versions
[citation]          # Optional: citation metadata (DOI, authors, etc.)
[ai]                # Optional: AI companion settings (provider, model, skills activation — see the AI CLI reference)
[plugins]           # Optional: plugin configuration (parsed but not executed in v0.38.1; see Plugin System)
[webhook]           # Optional: workflow-level webhook notifications
[engine]            # Optional: disk-pressure guard + scratch routing + protected data trees + placeholder gate
```

`reference_dir` 是裸顶层键，因此必须出现在第一个 `[table]` 头之前；它也接受放在 `[config]` 内。见[从 `reference_dir` 自动派生](#auto-derivation-from-reference_dir)。

---

## `[[include]]`——模块化工作流组合 {#include-modular-workflow-composition}

包含外部工作流文件，实现模块化、可复用的工作流设计：

```toml
[[include]]
path = "common/qc.oxoflow"
namespace = "qc"

[[include]]
path = "align.oxoflow"
```

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `path` | String | **是** | 被包含的 `.oxoflow` 文件路径 |
| `namespace` | String | 否 | 可选的包含规则名称命名空间前缀 |

使用本地路径或 `repo` + `ref` 固定的 include。`path` 中的原始 `http://` 和 `https://` URL 会被拒绝，且不发起网络请求；可变的远程内容会同时绕过模块固定和引擎的网络安全边界。

本地路径端点**失败关闭**：

- 声明 `repo` 但省略 `ref` 的 include 会被拒绝（“pin the module version”）——未固定模块是可变内容，与原始 URL 风险相同。
- 本地 `path` 会被规范化，并要求留在工作流根目录内（包含工作流的目录——宿主文件的 include 基目录，而不是包含模块自身的子目录）。`..` 路径段、绝对路径和指向该目录外的符号链接均被拒绝。合法的树内嵌套 `../` include 仍被接受；只有逃逸整个工作流根目录的别名会被拒绝。模块文件无法通过路径别名悄悄读取兄弟目录树（或主机密钥）。
- `repo` + `path` include 遵循相同的包含约束：解析后的仓库相对 `path` 被规范化，并要求留在固定模块缓存的 checkout 内，因此 `..`（或绝对路径）别名无法读取模块缓存之外的文件。
- 自包含或互相包含的循环在 include 深度上限处被拒绝，并报“circular includes”错误。

### 命名空间行为 {#namespace-behavior}

指定 `namespace` 时：

1. 包含文件中的所有规则名称都加前缀：`namespace::rule_name`
2. 包含文件内部的 `depends_on` 引用自动加前缀
3. 外部 `depends_on` 引用（指向包含文件之外的规则）保持不变

**示例：**

```toml
# qc.oxoflow
[[rules]]
name = "fastqc"
input = ["{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input}"

[[rules]]
name = "trim"
input = ["{sample}.fastq.gz"]
output = ["trimmed/{sample}.fastq.gz"]
depends_on = ["fastqc"]  # Internal reference - will become "qc::fastqc"
shell = "fastp {input} -o {output}"
```

```toml
# main.oxoflow
[[include]]
path = "qc.oxoflow"
namespace = "qc"

[[rules]]
name = "align"
input = ["trimmed/{sample}.fastq.gz"]
depends_on = ["qc::trim"]  # Reference to included rule with namespace
shell = "bwa mem ref.fa {input} > aligned/{sample}.bam"
```

结果规则：`qc::fastqc`、`qc::trim`、`align`

### 接口契约 {#interface-contracts}

`[[include]]` 可声明类型化接口——宿主必须接入什么、模块暴露什么，以及它读取的配置默认值。所有检查都在**验证时**运行；执行语义不变，没有契约的 include 行为与以前完全相同。

```toml
# qc.oxoflow
[[rules]]
name = "fastqc"
input = ["raw/{sample}.fq.gz"]      # the module's NEED
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input} -o {output}"

[[rules]]
name = "internal"
input = ["qc/{sample}_fastqc.html"]
output = ["qc/{sample}.bin"]        # internal — not declared below
shell = "true"

# main.oxoflow
[[include]]
path = "qc.oxoflow"
namespace = "qc"
inputs  = ["raw/{sample}.fq.gz"]    # host MUST produce these
outputs = ["qc/{sample}_fastqc.html"]  # module EXPOSES these
params  = { threads = "4" }         # config defaults (host values win)

[[rules]]
name = "download"
output = ["raw/{sample}.fq.gz"]     # wires the declared input
shell = "true"
```

| 字段 | 类型 | 描述 |
|---|---|---|
| `inputs` | Array of String | 宿主必须接入模块的文件模式。没有规则生产的具体声明输入（不含 `{` 通配符）会使验证失败并指出缺口；带通配符的声明输入无法静态检查（`{sample}` 输入不形成 DAG 边——占位符仅在运行时解析）——宿主负责接线 |
| `outputs` | Array of String | 模块向宿主暴露的文件。模块规则未生产的声明输出会使验证失败；宿主规则读取未在此声明的模块内部文件会产生封装警告。带通配符的宿主输入按结构匹配（字面前后缀相同，如 `qc/{sample}.tmp`），因此可能指向同一文件的模式也会警告；解析为不同字面量的模式无法静态检查 |
| `params` | Table | 模块读取的配置键默认值，按 profile 风格填充（`or_insert`——显式宿主值优先）。模块自身 `[config]` 条目填补剩余缺口：模块声明 `[config] trim_quality = "20"` 时，没有 `params` 的 include 保留该默认值，而任何宿主值（其自身 `[config]` 表或 `[[include]]` `params`）仍优先。被引用但无处定义的键仍是 [E005](glossary.md#diagnostic-codes) 错误 |
| `name` | String | 部分运行的模块身份（`run --module <name>`）。默认为包含文件的 stem（`rules/20_germline.oxoflow` → `20_germline`），因此现有组合工作流无需修改即可寻址 |
| `repo` + `ref` | String pair | 将包含路径固定到 git 仓库的 tag/branch/commit：`repo = "https://github.com/org/oxo-flow-modules"`、`ref = "v0.38.1"`、`path = "rules/qc.oxoflow"`。任何 git URL 均可（https/ssh/file://）；github.com 克隆回退到中国镜像。checkout 缓存于 `~/.cache/oxo-flow/modules/<repo>@<ref>@<hash>`（哈希区分易混淆的 repo/ref 对；`OXO_FLOW_MODULE_CACHE` 覆盖缓存根）——版本化模块、可复现组合。checkout 解析后的 HEAD SHA 按 include 记录在检查点（`include_resolutions`）中，并列于运行报告的 Provenance 章节，证明运行/恢复对实际使用的模块内容（branch/tag 固定每次激活都重新获取） |

### 模块中的样本域（`sample_groups` / `pairs`） {#sample-domain-in-modules-sample_groups-pairs}

模块可声明自己的 `[[sample_groups]]` 或 `[[pairs]]`，使其带通配符的规则（`{sample}`、`{pair_id}`、`{experiment}` 等）无需宿主重复声明即可 fan-out。这些声明在 include 时合并到宿主工作流，行为与宿主亲自编写完全相同：

```toml
# rules/germline.oxoflow — module declares its own sample domain
[[sample_groups]]
name = "all"
samples = ["S1", "S2"]

[[rules]]
name = "align"
input = ["reads/{sample}_R1.fastq"]
output = ["aligned/{sample}.sam.txt"]
shell = "cat {input[0]} > {output[0]}"
```

合并语义：

- 标识符（`group name`、`pair_id`）是**工作流全局的**——不按模块加命名空间。两个都需要名为 `all` 组的模块共享它，与两个宿主侧章节完全相同。
- **完全相同的重复声明**（标识符和内容均相同）合并为一项，并发出指出组/pair 的警告——与宿主侧重复声明的跨来源语义相同。
- **冲突声明**（标识符相同、内容不同）导致配置错误并指出双方，因为 fan-out 会产生冲突的任务/输出路径。
- 模块 `[workflow]` 中的 `sample_pattern` 被**忽略**（警告）：sample_pattern 是相对工作流根目录的文件系统扫描，从模块文件执行没有意义——对仓库缓存 include 更是完全错误。请在宿主 `[workflow]` 章节声明；发现的样本对所有模块规则可见。

---

## `[workflow]`——元数据 {#workflow-metadata}

```toml
[workflow]
name = "my-pipeline"
version = "1.0.0"
description = "A short description"
author = "Your Name"
```

| 字段 | 类型 | 必填 | 默认 | 描述 |
|---|---|---|---|---|
| `name` | String | **是** | — | 流水线名称 |
| `version` | String | 否 | `"0.1.0"` | 语义版本 |
| `description` | String | 否 | — | 人类可读描述 |
| `author` | String | 否 | — | 作者姓名或邮箱 |
| `interpreter_map` | Table | 否 | `{}` | 脚本扩展名的自定义解释器映射 |
| `genome_build` | String | 否 | — | 参考基因组构建标识（如 `"GRCh38"`、`"hg38"`） |
| `min_version` | String | 否 | — | 加载工作流所需的最低引擎版本：旧引擎在解析时拒绝（比较 major.minor.patch；两组件的 `"0.21"` 按 `"0.21.0"` 比较） |
| `format_version` | String | 否 | — | 用于兼容性的格式规范版本 |
| `pairs_file` | String | 否 | — | 定义实验-对照 pair 的外部 TSV/CSV/JSON 文件 |
| `sample_groups_file` | String | 否 | — | 定义样本组的外部 TSV/CSV/JSON 文件 |
| `metadata_file` | String | 否 | — | 逐样本 metadata 列的外部 TSV/CSV/JSON 文件，以 `{meta.<column>}` 寻址（见[样本元数据](#sample-metadata-metadata_file)） |
| `metadata_schema` | Table | 否 | — | metadata 表的验证契约：id 列、必填/类型/唯一/枚举/正则检查列、额外列策略及样本/pair 覆盖（见[元数据契约](#metadata-contract-workflowmetadata_schema)） |
| `pairs_pattern` | String | 否 | — | 自动发现 pair 的文件 glob 模式（如 `"aligned/{pair_id}/{exp}_vs_{ctrl}.bam"`） |
| `sample_pattern` | String | 否 | — | 自动发现样本的文件 glob 模式（如 `"raw/{sample}_R1.fastq.gz"`） |
| `on_complete` | String | 否 | — | 整个工作流成功完成后运行一次的 shell 命令（无失败规则）。使用 `{config.*}`、计数器 `{succeeded}`/`{failed}`/`{skipped}` 和 `{workdir}` 渲染；在工作流根目录按工作流 `shell_prelude` 运行。Best-effort：失败 hook 只警告，绝不改变运行状态。也在 `oxo-flow run --profile <name>` 上运行；`cluster submit` 拒绝。 |
| `on_error` | String | 否 | — | 工作流进入至少一个规则失败的终态后运行一次的 shell 命令。渲染和 best-effort 语义与 `on_complete` 相同；也在 `oxo-flow run --profile <name>` 上运行，`cluster submit` 拒绝。 |
| `profile_mode` | String | 否 | `"fill"` | `profiles/<name>.toml` 值如何合并到工作流配置：`"fill"` 只填充工作流未设置的键（现有值始终优先）；`"override"` 允许 profile 替换工作流值（嵌套表深度合并，标量/数组整体替换）。 |

### 工作流级终态 Hooks {#workflow-level-terminal-hooks}

`on_complete` / `on_error` 在整个工作流层级镜像规则级 `on_success` / `on_failure` hooks——即 nf-core `workflow.onComplete` / snakemake `onerror` 模式（完成邮件、清理、通知）：

```toml
[workflow]
name = "my-pipeline"
version = "1.0.0"
on_complete = "notify 'run done: {succeeded} succeeded, {failed} failed' --tag {config.project}"
on_error = "notify 'run FAILED: {failed} failed' --tag {config.project} && tar czf failed-run.tar.gz {workdir}/logs"
```

两个 hook 在每个工作流终态结果中恰好运行一次——本地路径的 `oxo-flow run` 和集群路径的 `oxo-flow run --profile <name>`（issue #1599）——包括 `--keep-going` 运行和不提交任何内容的已是最新重跑；没有规则失败时才触发 `on_complete`，否则触发 `on_error`。被中断的运行或成本预算停止选择 `on_error`。Web 启动的运行同样以子进程启动相同的 `oxo-flow run` CLI（Web 服务器没有自己的运行循环），因此这些 hook 也会触发。占位符：每个 `[config]` 键都可作为 `{config.<key>}`，另有 `{succeeded}`、`{failed}`、`{skipped}` 和 `{workdir}`。未知键保持字面量。

独立的 `oxo-flow cluster submit` 只渲染作业脚本，**不**运行这些 hook；声明 `on_complete`/`on_error` 的工作流在那里会**在计划期被拒绝**并指出问题 hook，而不是被静默丢弃——请移除 hook，或改用 `oxo-flow run --profile <name>`（或本地 `oxo-flow run`）。集群路径的规则级 hook 见[生命周期 Hooks](#lifecycle-hooks)。

**跨运行串联。** `on_complete` 中的命令在正在结束的运行内同步执行（受 `OXO_FLOW_HOOK_TIMEOUT_SECS` 限制，默认 300 秒），因此在那里启动的下游 `oxo-flow run` 会使上游进程保持存活，直到它完成——或在 hook 截止时被杀死。对于解耦串联，可分离下游运行，并由监督器通过 [`oxo-flow wait`](../commands/wait.md) 阻塞等待：

```toml
[workflow]
name = "upstream"
on_complete = "oxo-flow run validate.oxoflow --workdir {workdir}/validate --background"
```

```bash
oxo-flow run upstream.oxoflow
oxo-flow wait --workdir ./validate --timeout 3600   # 0 ok, 1 failed, 3 timeout
```

hook 是 best-effort：`on_complete` 失败绝不会改变上游运行状态，因此请根据 `wait` 退出码驱动自动化。把两步放在同一工作流中（`depends_on`）仍是最简单的进程内串联。

### 自定义解释器（`interpreter_map`） {#custom-interpreters-interpreter_map}

默认情况下，oxo-flow 根据文件扩展名自动检测解释器：

- `.py` → `python`
- `.py3` → `python3`
- `.R`, `.r` → `Rscript`
- `.sh`, `.bash` → `bash`
- `.jl` → `julia`
- `.pl` → `perl`
- `.rb` → `ruby`
- `.qmd`, `.Rmd`, `.rmd` → `quarto render`
- `.ipynb` → `jupyter nbconvert --to notebook --execute`
- `.smk` → `snakemake`
- `.nextflow` → `nextflow run`
- `.wdl` → `miniwdl run`

可在 `[workflow]` 章节覆盖或扩展此映射：

```toml
[workflow]
name = "custom-interpreters"

[workflow.interpreter_map]
".m" = "octave"
".sas" = "sas"
".py" = "/opt/conda/bin/python"  # Override default
```

此映射只应用于 [`script`](#script-execution-script) 字段。工作流加载时，每个映射的解释器值都按与显式 `interpreter` 字段相同的解释器路径规则验证（见[解释器路径验证](#interpreter-detection)），因此不安全映射会使 `validate`、`dry-run` 和 `run` 同样拒绝。

---

## `[config]`——配置变量 {#config-configuration-variables}

用户定义的键值对，规则中以 `{config.<key>}` 访问。每个配置键都可从 CLI 覆盖。

支持两种形式：

```toml
[config]
reference = "/data/ref/hg38.fa"             # plain value (implicit default)
samples_dir = "raw_data"
results_dir = "results"
min_quality = "30"
```

值可以是 TOML 字符串、整数、布尔值或数组。规则中的字符串插值使用 `{config.key}` 语法；数组值在 shell 中渲染为以空格连接的列表。

有几个键由**引擎注入**：

- `config.samples_list`（所有样本名，逗号连接）和 `config.pairs_list`（所有配对 ID，逗号连接）— 在 `expand_inputs` 中使用，无需手动维护并行列表即可跨样本或配对汇集。用户声明的 `config.samples_list` 与发现的样本取并集，两个列表也都会被 `--samples` 过滤重写。
- `config.paired_pairs_list`（control 非空的配对 ID，逗号连接）和 `config.paired_pairs_count`（其数量，整数；仅肿瘤队列为 `0`）— 即 `[[pairs]]` 的已配对子集。在 `expand_inputs` 中使用 `paired_pairs_list`，将队列聚合规则限定为真正配对的样本对，并用 `when = "config.paired_pairs_count != 0"` 门控仅配对规则（不要加引号 — 比较求值器直接解析整数右值，并将 `'0'` 视为不可解析），使仅肿瘤队列跳过它们，而非引用不可生产的输入。“已配对”指 control 字符串非空：TSV/CSV `pairs_file` 行将空白 control 单元格保留为空字符串。两个键始终存在（无配对含 control 时为空列表 / `0`），并遵循与 `pairs_list` 相同的 `--samples` 过滤重写和失效差异豁免。它们由引擎从 `[[pairs]]` 计算得出——在 `[config]` 中声明 `paired_pairs_list` 或 `paired_pairs_count`（普通或声明式）会在加载时以配置错误拒绝，这与会与用户声明取并集的 `samples_list` / `pairs_list` 不同。
- `config.samples_<group>`（每个 `[[sample_groups]]` 条目一个）。
- `config.<reference name>`（每个 `[[references]]` 条目的 `output`）；设置 `reference_dir` 时还包括十个派生路径（`reference_fasta`、`gene_annotation`、`bwa_index`、`bwamem2_index`、`bowtie2_index`、`star_index`、`hisat2_index`、`minimap2_index`、`gatk_dict`、`samtools_faidx`）。同名的显式 `[config]` 条目绝不覆盖它们。

### 声明式形式（内联表） {#declarative-form-inline-table}

面向用户的参数请使用声明式内联表形式。声明的键成为自动 CLI 标志（`--<key> <value>`），可设为必填，并携带元数据：

```toml
[config]
database  = { required = true, help = "Path to the BLAST database" }
threshold = { default = "1e-5", help = "E-value cutoff" }
mode      = { default = "dna", choices = ["dna", "rna"], type = "string" }
samples   = { required = true, type = "path", must_exist = true }
```

### 字段 {#fields}

| 字段 | 类型 | 描述 |
|---|---|---|
| `default` | String | 未通过 CLI 提供时的默认值 |
| `required` | Bool | 为 `true` 时必须在运行时提供（默认 `false`） |
| `help` | String | 错误消息中显示的人类可读描述 |
| `sensitive` | Bool | 在捕获的规则输出、记录命令、检查点/报告快照和错误摘要中把值掩码为 `***`——在进入 Web UI 或 AI 恢复之前（默认 `false`）。每个非空值都掩码；4 个及以上字符的值还掩码其 base64、百分号编码和 JSON 转义形式 |
| `type` | String | 验证预期值类型：`"string"`、`"int"`、`"float"`、`"bool"`、`"path"` |
| `choices` | Array of String | 允许值（要求 `type = "string"`） |
| `range` | String | 数值范围 `"min..max"`（要求 `type = "int"` 或 `"float"`） |
| `must_exist` | Bool | 路径必须在磁盘上存在（要求 `type = "path"`） |

### 在规则中使用 {#usage-in-rules}

这些值可在 shell 命令、输入/输出路径和 `when` 条件中通过 `{config.<name>}` 访问：

> **`sensitive = true` 与执行制品。** 敏感值不仅会在捕获输出中脱敏 — 在云集群后端
> （通过 `run --profile <NAME>` 使用 `[cluster] backend = "kubernetes"`、`"aws-batch"`、`"gcp-batch"` 或 `"tencent-batch"`，以及通过 `cluster submit -b …` 使用的相同后端）上，它还会在构建任何 manifest 之前从渲染后的作业正文中移出。每个值都成为带编号的
> `OXO_FLOW_SENSITIVE_<n>` 环境变量引用，在所有规则及所有数组元素中保持一致。名称每次运行只分配一次：值按长度降序（再按字典序）排列，短于 4 个字符的值保留在命令行中，因为无法安全替换。值本身必须来自后端的 secret 通道：
>
> - **Kubernetes** — manifest 添加 `env[].valueFrom.secretKeyRef`，指向 Secret `oxoflow-secrets`（键为变量名）。提交前在作业所在命名空间创建它：
>   `kubectl create secret generic oxoflow-secrets --from-literal=OXO_FLOW_SENSITIVE_0=<value>`.
> - **AWS Batch** — SubmitJob 载荷没有 secrets 字段；需在作业定义的 `containerProperties.secrets`（或 `environment`）上映射每个 `OXO_FLOW_SENSITIVE_<n>` 名称。
> - **GCP Batch** — 引擎已为每个路由的 `OXO_FLOW_SENSITIVE_<n>` 名称生成 `taskSpec.environment.secretVariables` 条目；它无法替你确定 Secret Manager 路径，因为项目属于你。请通过 `OXO_FLOW_SECRET_REFS` 提供 `NAME=REFERENCE` 映射（以 `;`、`,` 或换行分隔；格式错误的条目会被警告并跳过，绝不猜测），例如
>   `OXO_FLOW_SECRET_REFS='OXO_FLOW_SENSITIVE_0=projects/my-project/secrets/token/versions/latest'`.
>   并在引用的 secret 上授予 Batch 服务账号 `roles/secretmanager.secretAccessor` 权限。
> - **Tencent Batch** — `Task.EnvVars` 仅支持明文，SubmitJob 没有 secret 引用字段（Tencent 的 `Authentications` 是 COS 挂载机制，并非环境变量）。CVM 镜像或作业环境必须提供每个 `OXO_FLOW_SENSITIVE_<n>` 名称；否则引用展开为空，规则失败。
>
> 本地 `docker`/`singularity` 运行按名称转发相同变量（`docker run -e NAME`，以及子进程环境中的 `APPTAINERENV_NAME`/`SINGULARITYENV_NAME`），因此该值也不会进入容器 argv。本身为绝对主机路径的敏感值会保留自动只读 bind mount：挂载由主机 shell 从路由后的变量展开（`-v "$OXO_FLOW_SENSITIVE_<n>":"$OXO_FLOW_SENSITIVE_<n>":ro`），因此包装器字符串和规则 shell 的 argv 只携带引用。docker 客户端本身必然收到展开后的路径作为挂载源 — 若不看到路径，运行时就无法表达 bind mount — 而嵌入更长路径内部的值会被跳过（并警告），不会把该值重新物化为字面量。若操作者未提供 secret，引用展开为空，规则会明确失败，而不是把值泄漏到制品中。
>
> **HPC 调度器后端**（`slurm`、`pbs`、`sge`、`lsf`）通过各自的通道采用相同路由方式：提交规则前，驱动程序在运行目录旁写入私有的 `0o600` 环境文件（`<rule>.<n>.secrets.env`），其中只保存该规则命令实际使用的引用；生成的作业脚本在 `env -i` 包装器内、执行命令前加载该文件。因此调度器脚本正文只携带 `$OXO_FLOW_SENSITIVE_<n>`，绝不携带字面值，`squeue`/`qstat`/`bjobs` 和批处理系统自身日志也都不会看到该值。数组作业每条规则使用一个环境文件（数组元素共享），重新提交时刷新，chunk 结算时删除。短于 4 个字符的 `sensitive = true` 值仍按云路径的完全相同方式，以字面形式保留在命令行中。

```toml
[[rules]]
name = "blast"
shell = "blastn -db {config.database} -evalue {config.threshold} -query {input} -out {output}"
```

引用在任何位置都未定义的 `{config.<key>}` — 即 `[config]`、CLI 覆盖和上述引擎注入键均不存在 — 是 **[E005](glossary.md#diagnostic-codes) 错误**。`run` 和 `dry-run` 在构建 DAG 前于计划时硬失败：`workflow references undefined config variables — fix before running: …`，并列出每个问题规则和字段。扫描覆盖 shell 命令、脚本路径、输入/输出路径、`log`、`benchmark`、`output_pattern`、生命周期钩子、`when` 条件，以及所有环境规范字符串（规则内联环境上的 `environment.conda`、`environment.singularity` 等，以及 `[env_groups.<name>]` / `[defaults] environment` 字段，报告为 `environment: env_group '<name>' singularity references undefined config variable '<key>'`）。此门控独立于执行时占位符门控（`[engine] strict_placeholders`），且**不会**被 `strict_placeholders = false` 或 `OXO_FLOW_STRICT_PLACEHOLDERS=0` 放宽 — 未定义键没有可警告的值，因此运行在规划任何规则前中止。`validate` 和 `lint` 以静态 [E005](glossary.md#diagnostic-codes) 诊断报告同一问题，因此文档推荐的 validate → dry-run → run 路径会首先捕获它。

同一计划期门禁（由 `run`、`dry-run` 和 web 运行准入共享）还会在构建 DAG 之前拒绝无效的 `when` 条件：未识别的裸标识符（E018）或格式错误的 `regex_extract(...)`（W030）或 `json_value(...)`（W048）调用会以 `workflow has invalid when conditions — fix before running: …` 标题失败；当至少有一条发现是 E005 时使用上面的未定义配置标题。W029（`len(config.<key>)` 与非数值阈值比较）仅限 lint：门控求值为 false，规则像任何为假的 `when` 一样被剪除，绝不中断计划期。

### CLI {#cli}

```bash
# Provide a required value (direct flag form)
oxo-flow run pipeline.oxoflow --database refs/nt

# Attached form
oxo-flow run pipeline.oxoflow --database=refs/nt

# Key=value form directly after the workflow file
oxo-flow run pipeline.oxoflow database=refs/nt

# Override several values
oxo-flow run pipeline.oxoflow --database refs/nt --threshold 1e-3

# Legacy --arg form (still supported)
oxo-flow run pipeline.oxoflow --arg database=refs/nt --arg threshold=1e-3
```

### 优先级 {#precedence}

CLI 覆盖 > 声明的 `default` > 若 `required` 且未设置则报错。

覆盖键仅连字符与下划线不同时，会解析到声明拼写：`[config]` 中设置 `threads_max = { default = "4" }` 时，`--threads-max=8` 设置 `threads_max`（也接受 `--threads-max 8` 空格形式）。这对 `sensitive` 键尤其重要——掩码和检查点快照以声明拼写为键——但适用于每个声明键。与任何声明键都不匹配的键保持不变。

---

## `[[references]]`——自动构建的索引与参考数据 {#references-auto-built-indexes-reference-data}

`[[references]]` 用于**外部、预先暂存**的参考产物：缺失时引擎在规则 DAG 运行之前构建它们。工作流内部派生（例如上游规则生成的 STAR 索引）必须改为通过普通规则 `output`/`input` 边传递——reference 条目无法消费规则输出，因为引用在 DAG 存在之前构建。

声明需要引擎在缺失时自动构建的参考产物（索引、数据文件）。每个 `[[references]]` 条目指定来源、输出和构建命令。引擎在 `.oxo-flow/reference-checkpoint.json` 中跟踪已构建状态，绝不无故重建：每个条目保存定义及构建命令引用的配置值的指纹。源文件的**内容状态**加入指纹：每个源文件的大小和 mtime，加上不超过 64 MiB 文件的内容哈希——因此对这些文件，即使同路径替换保留时间戳（`cp -p`、`rsync -t`、`git checkout`）也会触发重建；更大的源文件由大小 + mtime 保护。编辑构建/来源/输出、改变引用的配置值或触碰源文件也会触发重建，通过声明 `input` 路径消费该产物的规则（及其下游）会失效，从而重新生成输出。

设置 `reference_dir` 时，无需显式 `[[references]]` 块即可自动派生八种标准索引：samtools faidx、BWA、BWA-MEM2、Bowtie2、minimap2、STAR、HISAT2 和 GATK 序列字典（见下文[自动派生表](#auto-derivation-from-reference_dir)）。

使用 `--skip-ref-build` 跳过自动参考构建。

### Syntax {#syntax}

```toml
[[references]]
name = "bwa_index"
source = "{reference_dir}/genome.fa"
output = "{reference_dir}/bwa/genome.fa"
build = "mkdir -p {reference_dir}/bwa && bwa index -p {output} {source}"
threads = 8
memory = "8G"
description = "BWA index for alignment"

[references.environment]
conda = "envs/bwa.yaml"
```

### 字段 {#fields_1}

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `name` | String | 是 | 唯一名称（用于检查点跟踪） |
| `source` | String | 否 | 用于新鲜度检查的源文件 |
| `output` | String | 是 | 构建产物路径 |
| `build` | String | 是 | 从来源生成输出的 shell 命令 |
| `threads` | Integer | 否 | 构建命令的 CPU 线程数 |
| `memory` | String | 否 | 内存上限（如 `"64G"`） |
| `description` | String | 否 | 人类可读描述 |
| `environment` | Table | 否 | 提供构建工具的环境——与 `[rules.environment]` 相同规范（conda/mamba/docker/…）。没有它时构建在裸系统 shell 中运行，因此需要工作流工具（`bowtie2-build`、`STAR --runMode genomeGenerate` 等）的构建**必须**声明一个。环境首次使用时创建，并通过同一缓存与规则共享。 |

### 内置构建器模板 {#built-in-builder-templates}

可命名内置模板，而不是手写 `build` shell——引擎将其展开为规范命令（任何含空白或 shell 语法的字符串都视为手写命令并原样通过）：

| 模板 | 产物 |
|---|---|
| `samtools_faidx` | `.fai` 索引 |
| `picard_dict` | `.dict` 序列字典 |
| `bwa_index` | BWA 五个索引文件（`.amb/.ann/.bwt/.pac/.sa`；前缀从 `output` 派生） |
| `star_index` | STAR 基因组目录（`output` = `--genomeDir`） |
| `bismark_index` | Bismark `Bisulfite_Genome` 目录（`source` = FASTA 目录） |

```toml
[[references]]
name = "genome_bwa"
source = "refs/genome.fa"
output = "refs/genome.fa.bwt"
build = "bwa_index"
threads = 8
```

未知模板名、缺失输出和重复 reference 名称会在 `validate` 时被拒绝。此外，每个 reference 注入具名配置值——`config.<name>` = 其 `output`——因此规则可通过 `{config.genome_bwa}` 消费产物，无需重复路径。

### 从 `reference_dir` 自动派生 {#auto-derivation-from-reference_dir}

`[config]` 包含 `reference_dir` 且未声明显式 `[[references]]` 块时，引擎自动派生八种标准参考：

| Name | Output |
|---|---|
| `samtools_faidx` | `{reference_dir}/genome.fa.fai` |
| `bwa_index` | `{reference_dir}/bwa/genome.fa.bwt` |
| `bwamem2_index` | `{reference_dir}/bwamem2/genome.fa.0123` |
| `bowtie2_index` | `{reference_dir}/bowtie2/genome.fa.1.bt2` |
| `minimap2_index` | `{reference_dir}/genome.fa.mmi` |
| `star_index` | `{reference_dir}/star/SAindex` |
| `hisat2_index` | `{reference_dir}/hisat2/genome.fa.1.ht2` |
| `gatk_dict` | `{reference_dir}/genome.dict` |

`reference_dir` 还自动派生配置默认值，如 `reference_fasta`（`{reference_dir}/genome.fa`）和 `gene_annotation`（`{reference_dir}/genes.gtf`）。用户可通过显式声明覆盖任何自动派生参考。

### CLI {#cli_1}

```bash
# Auto-build missing references
oxo-flow run pipeline.oxoflow -j 16

# Skip reference building (assume pre-built)
oxo-flow run pipeline.oxoflow --skip-ref-build
```

---

## `[defaults]`——默认设置 {#defaults-default-settings}

应用于所有规则，除非显式覆盖：

```toml
[defaults]
threads = 4
memory = "8G"
environment = { conda = "envs/base.yaml" }
shell_prelude = "set -euo pipefail"
```

| 字段 | 类型 | 描述 |
|---|---|---|
| `threads` | Integer | 默认 CPU 线程数 |
| `memory` | String | 默认内存分配 |
| `environment` | Table | 默认环境规范 |
| `shell_prelude` | String | 单独一行前置到每条规则命令、hook、参考构建和集群作业脚本的 shell 文本——如用于 fail-fast shell 的 `set -euo pipefail`。**可选**：默认为空，因此现有工作流保持精确命令文本。在所有执行路径的环境包装器（容器、conda）内应用。`pipefail` 需要 bash（只有缺少 bash 时引擎才回退到 `sh`） |
| `time_limit` | String | 默认 wall-time 上限（如 `"48h"`），应用于未设置 `resources.time_limit` 的每条规则——集群路径的 SBATCH `-t` 值 |
| `staging_mode` | String | 未自行设置 `staging_mode` 的规则的默认远程输入暂存模式（`"eager"`、`"stream_fifo"`/`"stream"`、`"passthrough"`）——见[远程暂存与上传](cloud-storage.md#remote-staging-and-upload) |

### Conda/mamba 环境命名 {#condamamba-environment-naming}

对于文件型环境规范，conda/mamba 环境名派生为 `<stem-or-yaml-name>-<hash8>`，其中 `hash8` 是 YAML **内容** SHA-256 的前 8 个十六进制字符。相对环境文件规范（`conda`、`mamba`、`pixi`、`venv_requirements`）相对**工作流目录**解析——这是工作流文件中相对路径的唯一基目录；使用 `--workdir` 时引擎自动锚定它们，因此从工作目录运行的规则 shell 仍能找到规范。`venv`（后端在工作目录创建的目录）和 `conda_prefix`/`mamba_prefix`（工作流树外的环境存储）保持相对工作目录。因此，两个工作流即使以相同名称提供不同 YAML，也会构建到不同环境，而不是静默共享一个前缀；内容相同则保留同一名称，规范仍可去重。非文件规范（纯名称或内联字符串）保留纯名称。注意：采用此约定后的首次运行会以新名称重建一次环境——若在意磁盘空间，请用 `conda env remove -n <old>` 移除旧的纯名称环境。

---

## `[report]`——报告配置 {#report-report-configuration}

配置报告生成行为。报告由可插拔章节系统构建——每个章节由 `ReportSectionGenerator` 生成。使用 `sections` 控制运行哪些生成器。

```toml
[report]
template = "report.html"
sections = ["universal", "workflow-info", "commands", "clinical-compliance"]
```

| 字段 | 类型 | 描述 |
|---|---|---|
| `template` | String | 报告模板：内置名称 `"report.html"`，或模板文件路径（先工作流目录，后 cwd）。仅适用于 HTML 输出；渲染失败时警告并回退默认渲染器 |
| `format` | Array | `oxo-flow report` 的默认输出格式。优先级：显式 `-f` 优先；否则可识别的 `-o` 扩展名（`json`、`md`、`pdf`）；否则 `format` 的**第一**项（`html`、`json`、`md`、`pdf`）；否则 `html`。多项时使用第一项并对额外项警告（`--strict` 下失败） |
| `sections` | Array | 要包含的报告章节。为空（或省略）时运行所有适用生成器。可用内置 ID：`universal`、`execution-status`、`failure-diagnosis`、`ai-repair`、`clinical-compliance`、`workflow-info`、`commands`、`file-manifest`、`environment`、`metrics`、`sample-matrix`、`provenance`、`task-summary`、`software-versions`、`rule-captions`、`aggregate-metrics`——共 16 个（运行 `oxo-flow report --list-sections` 获取实时列表） |

### 章节如何工作 {#how-sections-work}

每个章节 ID 映射到已注册的 `ReportSectionGenerator`：

| 章节 ID | 描述 | 激活时机 |
|---|---|---|
| `universal` | 带 QC 指标和任务计数的仪表板 | 始终 |
| `workflow-info` | 名称、版本、作者、配置、样本/pair 数 | 始终 |
| `commands` | 每条规则的展开 shell 命令 | 始终 |
| `file-manifest` | 输入和输出文件列表 | 始终 |
| `environment` | 可用后端和 oxo-flow 版本 | 始终 |
| `ai-repair` | AI 修复循环：应用的修复、验证重跑尝试和结果 | 仅有检查点修复记录时 |
| `clinical-compliance` | 静态能力和审计声明章节；不生成变异分类、ACMG/AMP 解释或临床结论 | 仅临床领域工作流，或显式列于 `[report].sections` 时 |
| `execution-status` | 逐规则执行状态和 benchmark 指标 | 仅有检查点时 |
| `software-versions` | 逐规则声明软件，nf-core 风格：docker `image:tag`、module `tool/version`、带 sha256 哈希的环境文件——静态声明，有意不记录运行时包版本（见[报告](reporting-system.md#software-versions-section)） | 任一规则声明环境时 |
| `rule-captions` | 逐规则 `report` 注解渲染为 markdown——见[规则标题](#rule-captions) | 任一规则声明 `report` 时 |
| `aggregate-metrics` | 跨工具的 MultiQC 风格样本 × 指标矩阵，加 `*_mqc.json` 自定义内容 | 发现指标或自定义内容文件时 |

领域（DNA-seq、RNA-seq、表观基因组或通用）从工作流中的工具名称自动检测。自定义生成器可通过编程注册。

### 规则标题 {#rule-captions}

规则可携带 `report` 注解——在报告的 `rule-captions` 章节渲染的标题文本（相当于 Snakemake `report()`）。有两种 TOML 形式：

```toml
[[rules]]
name = "qc"
shell = "fastp -i {sample}.fq"
# Inline caption (markdown allowed):
report = """
# QC summary
Reads trimmed with fastp; per-sample Q30 below.
"""

[[rules]]
name = "align"
shell = "bwa mem -t {threads} {input} > {output}"
# Structured form: a markdown/text file relative to the workdir,
# and/or an inline caption (at least one of the two):
report = { file = "notes/alignment.md", caption = "Alignment QC" }
```

渲染时，每个已执行规则实例贡献一个 markdown 子章节，按规则声明顺序排列：

- 检查点的执行期标题优先——它是运行实际读取的内容（`report.file` 内容在规则完成时捕获，因此之后编辑文件不会静默改变已完成的报告）。
- 没有执行记录时（dry run 或此功能之前的检查点），声明注解在报告时解析：先内联标题，再相对工作目录的 `report.file`。
- `report.file` 缺失或不可读绝不让报告失败——该规则只是不贡献标题。

标题渲染为字面文本/markdown，而不是被解释的 HTML：在 Markdown 报告中显示为围栏块，在 HTML 报告中显示为转义后的 `<pre>`——有意做到 XSS 安全，因此标题中的图片链接、脚本和其他内联 HTML 会原样显示，而不是执行。不支持嵌入图形（报告自身的 aggregate-metrics 章节可根据声明指标渲染内联 SVG 图表）。

---

## `[[rules]]`——规则定义 {#rules-rule-definitions}

每个 `[[rules]]` 条目定义一个流水线步骤。双方括号表示 TOML 表数组。

### 基本示例 {#basic-example}

```toml
[[rules]]
name = "align"
input = ["{sample}_R1.fastq.gz", "{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem -t {threads} {config.reference} {input} | samtools sort -o {output}"

[rules.resources]
threads = 16
memory = "32G"
```

### 全部字段 {#all-fields}

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `name` | String | **是** | 唯一规则标识符 |
| `input` | Array of strings | 否 | 输入文件路径。可选（默认空）——无 `input` 的规则合法（如纯生产者或设置步骤；需要排序时与 `depends_on` 配合） |
| `output` | Array of strings | 否 | 输出文件路径。可选（默认空）——无声明输出的纯 shell 规则可验证并运行；排序请与 `depends_on` 配合。条目是字面路径：普通输出中的 glob 元字符（如 `?`、`[` 或 `*`）是文件名字符，不是模式（只有 `protected_output` 支持 shell glob） |
| `output_pattern` | String | 否 | 运行时发现的输出模式：规则完成后由文件系统扫描枚举输出；其通配符的下游使用方按发现值实例化。模式中的 `[[values]]` 通配符改为计划期 fan-out 触发器。与 `output`/`transform`/`input_groups` 互斥——见[运行时发现的输出](#runtime-discovered-outputs-output_pattern) |
| `shell` | String | 否 | 要执行的 shell 命令 |
| `script` | String | 否 | 带可选参数的脚本文件路径（自动检测解释器），或解释器引导的命令形式，如 `python scripts/gen.py --arg` |
| `description` | String | 否 | 规则作用的人类可读描述 |
| `report` | String or Table | 否 | 由 `rule-captions` 报告章节渲染的报告注解。内联文本：`report = "# QC summary\nReads trimmed with fastp."`（允许 markdown）。或表：`report = { file = "notes/qc.md", caption = "Alignment QC" }`，其中 `file` 是相对工作目录解析的 markdown/文本文件（`file`/`caption` 至少一个必填）——见[规则标题](#rule-captions) |
| `threads` | Integer | 否 | *（已弃用）*CPU 线程——请用 `resources.threads`。仍生效，但 `oxo-flow lint` 以 W025 建议移到 `[rules.resources]` |
| `memory` | String | 否 | *（已弃用）*内存分配——请用 `resources.memory`。仍生效，但 `oxo-flow lint` 以 W025 建议移到 `[rules.resources]` |
| `resources` | Table | 否 | 完整资源规范（threads、memory、gpu、disk、time_limit、partition、groups） |
| `environment` | Table | 否 | 环境规范 |
| `transform` | Table | 否 | 统一 scatter-gather 算子（split → map → combine） |
| `when` | String | 否 | 条件表达式——为 `false` 时跳过规则。可调用只读运行时函数（`reads_count`、`wc_lines`、`file_size`、`file_exists`、`regex_extract`、`json_value`）检查运行工作目录中的文件；见[数据依赖 `when` 门禁](#data-dependent-when-gates) |
| `envvars` | Table | 否 | 要注入的环境变量字典 |
| `params` | Table | 否 | shell 模板的用户定义参数 |
| `pre_exec` | String | 否 | 在主 shell 命令*之前*运行的命令 |
| `on_success` | String | 否 | 规则成功后运行的命令 |
| `on_failure` | String | 否 | 规则失败后运行的命令（所有重试耗尽后） |
| `retries` | Integer | 否 | 失败重试次数（默认 0） |
| `interpreter` | String | 否 | 脚本执行的显式解释器 |
| `checkpoint` | Boolean | 否 | 此规则完成后启用检查点重入（要求 `checkpoint_manifest`） |
| `checkpoint_manifest` | String | 否 | 检查点规则运行时写入、用于声明新样本的 TOML manifest 路径（相对工作目录，展开 `{config.x}`） |
| `scatter` | Table | 否 | 对变量 fan-out 并行执行，可选择 gather |
| `expand_inputs` | Table | 否 | 输入模式的笛卡尔积展开 |
| `input_groups` | Array of tables | 否 | 按模式通配符将文件分组为每组一个实例（Nextflow `groupTuple` 模式）——见[输入分组](#input-groups-input_groups) |
| `priority` | Integer | 否 | 执行优先级（越高越先；默认 0） |
| `target` | Boolean | 否 | 默认目标：没有显式 `-t`/`--module` 的 `run`/`dry-run` 构建标记 `target = true` 的规则**及其传递生产者**；没有标记规则时运行完整 DAG（显式 `-t` 始终优先） |
| `required` | Boolean | 否 | 此规则失败时流水线失败，即使没有下游依赖 |
| `optional` | Boolean | 否 | 输入不存在时跳过规则（不报错）——字面 glob 仅在无匹配时视为缺失 |
| `benchmark` | String | 否 | 逐实例 benchmark 文件：规则完成后引擎将采样指标（wall time、峰值 RSS、内存上限、CPU 秒数、重试次数）以 JSON 写入此路径——路径中的引擎通配符逐实例解析，写入失败绝不让规则失败 |
| `log` | String | 否 | 规则日志路径。引擎创建父目录（本地运行和集群脚本中，均在通配符/配置展开后逐规则实例创建），展开路径中的 `{config.x}`/通配符，并在 shell 中接入 `{log}` 占位符（渲染为相对工作目录；`scratch = true` 时为绝对路径）——但**填充文件是规则的责任**，通常在 shell 中使用 `2> {log}`，因此只有工具写 stderr 时才有内容（捕获的 stdout/stderr 尾部无论如何都保存在检查点 `rule_runs` 中）。自行记录到其他位置的工具会使声明日志为空；这绝不意味着诊断丢失，声明日志*和*两个捕获尾部都为空的成功规则会得到一条 Info 提示，说明工具可能自行记录日志 |
| `group` | String | 否 | 保留元数据：集群 array 按设计以规则模板名分组；此标签为外部工具往返保留 |
| `cache_key` | String | 否 | 内容寻址输出复用：键、输入、输出和渲染命令与先前运行哈希一致时恢复缓存输出 |
| `input_function` | String | 否 | 动态输入解析的声明函数名——**尚未调用**：引擎不执行动态输入解析，输入列表保持原声明，`lint` 以 W036 标记每次使用。请改为静态声明输入（`input`、glob 输入、`expand_inputs`） |
| `rule_metadata` | Table | 否 | 领域特定元数据（assay、organism 等）——供外部工具往返的表面；引擎本身不渲染它 |
| `types` | Table | 否 | 规则通道的生物类型契约：`inputs` / `outputs` 将通道名（或 `default`）映射到类型表达式。违规使验证失败并在任何计算前中止 `run`——见[生物类型契约](#biological-type-contracts-types) |
| `env_group` | String | 否 | 引用 `[env_groups]` 中的具名环境 |
| `depends_on` | Array | 否 | 显式规则级依赖（按规则名） |
| `extends` | String | 否 | 继承基础规则设置 |
| `retry_delay` | String | 否 | 重试间隔（如 `"5s"`、`"30s"`、`"2m"`） |
| `temp_output` | Array | 否 | 规则自身覆盖的临时产物（如 `.tmp.bam`）。规则**失败**时清理（防止陈旧部分文件伪装成完成运行）；成功时保留——成功路径删除请标记 `temporary = true` |
| `temporary` | Boolean | 否 | 完全成功运行且所有依赖完成后删除规则输出，并记录 tombstone，使未来运行按需重新生成（叶规则保留输出） |
| `scratch` | Boolean | 否 | 在隔离的逐实例临时目录中执行：输入渲染为绝对路径，写入其中的声明输出移回主工作目录并验证，成功时删除临时目录（失败时保留并附路径说明）。适用于写固定文件名或污染工作目录的工具。临时目录可卸载到配置的 `[engine]` 临时层——见[临时层阶梯](#scratch-tier-ladder)。仅本地执行器：集群路径在任何提交前拒绝可运行规则声明 `scratch = true` 的工作流 |
| `singleton` | Boolean | `false` | 声明有意只运行一个实例。`output` 中没有样本域绑定的规则恰好运行一次；`singleton = true` 静默 `lint` 对未绑定 `{meta.<column>}` 的 [W041](../reference/glossary.md#diagnostic-codes) 警告，并退出 `{meta.<column>}` 隐含的样本 fan-out。它**不会**放宽执行期占位符门禁——渲染后仍存在的 `{meta.*}` 令牌（metadata 多行且无样本式绑定）仍致命，`{sample}`/`{group}`/`{input…}` 残留亦然。单行 metadata 表是受支持的常量读取；真正的工作流常量请用 `{config.<key>}` |
| `protected_output` | Array | 否 | 引擎绝不销毁的输出：失败失效跳过它们（不删除、不移到 `<name>.oxo-failed`），即使 `--force`，`oxo-flow clean` 也以 `(protected — skipped)` 诊断拒绝。与普通 `output` 路径不同，这里的条目是模式：精确路径、`{wildcard}` 模式（`results/{sample}.bam`）和 shell glob（`results/*.bam`——`*` 不跨 `/`）均受支持，且 glob 形式也作为 DAG 生产者声明，匹配具体/glob 输入/目录使用方，其中目录过滤器与 glob 输入按模式重叠匹配（`ref/*.secret` 与 `a*` 和 `ref/a*.secret` 重叠）。glob 解析器拒绝的模式（`***`、组件中段 `a**b`、未闭合 `[a-b` 范围、包含 `/` 的字符类如 `ref/[/]`/`ref/[a/b]`）使工作流验证失败——保护拼写错误是硬错误，绝不会静默留下无保护文件；模式与候选输出会像其他 glob 路径一样规范化 `./` 和重复的 `/`。其余含义仅为建议性：规则自身命令在重跑时仍可覆盖它们 |
| `tags` | Array | 否 | 分类标签（如 `["qc", "alignment"]`） |
| `ancient` | Array | 否 | 排除在新鲜度跟踪和输入清单之外的输入——绝不触发重新执行（参考文件；声明中的引擎通配符按结构匹配展开输入） |
| `localrule` | Boolean | 否 | 将规则固定到本地执行：集群路径（带 `[cluster]` 块的 `run --profile`、真实/`--dry-run` 的 `oxo-flow cluster submit`，以及集群路由的 `dry-run --profile`——会将计划标记为不可运行/非零）拒绝此类规则——在任何提交/脚本写入之前失败并指出所有违规者，因为跳过它们会在输出永不落地时解除下游阻塞。使用 `localrule` 的工作流请走本地路径（`oxo-flow run`）；单次运行中的本地+集群混合执行需要调度器侧本地执行器，尚未构建（见[资源调优](../how-to/resource-tuning.md)） |
| `format_hint` | Array | 否 | 已解析和验证，但引擎**尚未使用**（计划用于 I/O 优化）；`oxo-flow lint` 以 **W038** 标记每次使用 |
| `pipe` | Boolean | 否 | 为**远程**输入默认选择 `staging_mode = "stream_fifo"`：每条远程输入在规则运行时下载并流入具名 FIFO（本地输入不受影响——原地读取）；同规则显式 `staging_mode` 优先。等价于 `staging_mode = "stream_fifo"` |
| `staging_mode` | String | 否 | 此规则的远程输入暂存模式：`"eager"`（默认——规则运行前将完整对象下载到本地临时区）、`"stream_fifo"`/`"stream"`（按需通过 FIFO 流式传输，不缓存到磁盘）或 `"passthrough"`（别名 `pass_through`——为原生云 I/O 工具保留原始远程 URI）。覆盖此规则的 `[defaults]` / `[engine]` staging_mode——见[远程暂存与上传](cloud-storage.md#remote-staging-and-upload) |
| `checksum` | String | 否 | 选择将规则输出纳入校验和记录和内容验证：`"sha256"` 或 `"md5"`。完成时对展开输出哈希，并记录到检查点 `checksums` 映射（`<algorithm>:<hex>`）——**无需** `--provenance`。新鲜度门禁按声明算法重新计算每个记录输出，因此即使 mtime 看似新鲜，篡改内容也会重新执行，`oxo-flow provenance verify` 也按记录算法重新验证。无效算法在解析时拒绝。没有此字段的规则仅在 `--provenance` 下记录（sha256） |
| `resource_hint` | Table | 否 | 动态调度资源估算提示——`input_size` 和 `memory_scale` 输入内存估算器；`runtime` 和 `io_bound` 已解析但当前**不被任何东西消费**，`lint` 以 `W037` 标记 |

> **运行路径字段验证。** 规则*名称*（字符集：字母数字、`_`、`-`、`:`）、`resources.memory`/`memory` 格式（`<number><G|M|K|T>`）、线程数和 `retry_delay` 格式在工作流解析时验证——无效值会在任何展开或渲染前使运行失败，因此第三方 `[[include]]` 的值绝不会到达渲染后的 docker/调度器/shell 命令行。设计级检查（GPU/后端配对、`output_pattern` 一致性）仍在展开时进行，以运行其上下文感知诊断。

**注意：** 规则声明输出时，至少必须提供 `shell`、`script` 或 `transform` 之一。同时定义 `shell` 和 `script` 时，它们顺序执行：先 shell，后 script。

### 环境规范 {#environment-specification}

默认每条规则声明一个后端（取消注释所需后端）。要提供显式、可选的优先级/回退链，可**同时**声明多个后端并附 `prefer = [...]` 顺序——见下文[后端优先级与回退](#backend-priority-and-fallback)。

```toml
[[rules]]
name = "example"
# Conda
environment = { conda = "envs/tools.yaml" }

# # Pixi
# environment = { pixi = "envs/pixi.toml" }

# # Docker
# environment = { docker = "biocontainers/bwa:0.7.17" }

# # Singularity
# environment = { singularity = "docker://biocontainers/bwa:0.7.17" }

# # Python venv
# environment = { venv = ".venv/" }

# # HPC modules
# environment = { modules = ["gcc/11.2.0", "openmpi/4.1.1"] }

# # Mamba / micromamba (auto-detects binary, same YAML format as conda)
# environment = { mamba = "envs/qc.yaml", mamba_prefix = ".oxo-flow/envs" }

# # Conda with custom prefix
# environment = { conda = "envs/qc.yaml", conda_prefix = ".oxo-flow/envs" }

# # venv with custom requirements file
# environment = { venv = ".venv/", venv_requirements = "envs/dev-requirements.txt" }

# # Reference a named environment group (defined in [env_groups])
# env_group = "qc_env"
```

#### 后端优先级与回退 {#backend-priority-and-fallback}

单后端环境是默认且最严格的形式：绝不回退到其他后端。规则**只有**在提供显式 `prefer = [...]` 优先级列表时才能一起声明多个可运行后端（issue #1605）：

```toml
environment = { pixi = "envs/pixi.toml", conda = "envs/tools.yaml", prefer = ["pixi", "conda"] }
```

运行时解析器按 `prefer` 顺序遍历候选，选择执行主机上第一个可用后端（二进制存在且运行时可用——Docker 还检查 daemon 是否响应）；后续条目是可选回退，不是静默替换。`prefer` 条目必须是已知后端名（`mamba`、`conda`、`pixi`、`docker`、`singularity`、`venv`、`modules`、`system`）、唯一，且至少一个符合条件；`system` 始终符合条件，是显式主机 shell 选项。没有 `prefer` 却声明多个后端、无效 `prefer`、选择不到东西的 `prefer`、`modules` 与其他后端组合，或操作者偏好排除所有声明后端，均为验证错误 [E026](../reference/glossary.md#diagnostic-codes)——同时也是 `run`/`dry-run`/`cluster submit`、锁路径和 `env list <workflow>` 的计划期门禁。`prefer` 可用于规则 `environment`、`[defaults].environment` 和 `[env_groups.*]`。

操作者无需编辑工作流即可覆盖选择：`OXO_FLOW_ENV_PREFER`（逗号分隔后端名）优先于工作流 `[cluster] environment_prefer` 列表。操作者覆盖替换作者的 `prefer`，并将符合条件范围限制为其中命名的声明后端（列出时加 `system`）；若排除所有声明后端，运行以可操作诊断失败关闭。静态规范文件检查（conda/mamba YAML、pixi manifest）只应用于争夺选择的候选——第一个主机可用候选，或都不可用时的所有符合条件候选（issue #1649）——因此选中候选的缺失/无效规范失败关闭，而未使用回退的规范不会使 `run`、`env check`、`validate` 或 `dry-run` 失败。选中后端记录在检查点（`rule_runs.<rule>.selected_backend`），由 `report` 指出；切换它——编辑 `prefer`、导出不同操作者偏好，或主机失去首选二进制（能力回退）——与任何其他环境变化一样使完成规则失效。集群路径的作业脚本包装按提交主机解析器视图选择（不探测计算节点可用性；`run` 预检是本地失败关闭门禁）。工作流锁和检查点 `env_lock_identity` 归因于生成它们的主机所选后端，因此 `run --locked` 拒绝静默回退到与固定值不同的后端。

**`container` 不是环境键（E017）。** 邻近工作流方言把镜像字段称为 `container`；`.oxoflow` 显式命名后端。请写 `environment = { docker = "image:tag" }` 或 `environment = { singularity = "docker://image:tag" }`。提示仅限环境表（`[rules.*.environment]`、内联 `environment = { ... }`、`[defaults].environment`、`[[references]] #N.environment` 和 `[env_groups.*]`）；其他位置的 `container` 键仍是普通未知键。仅厂商提供的 10x 流水线（`cellranger`、`cellranger-arc`、`spaceranger`）没有 Bioconda 包——请从你提供的镜像运行并固定 tag。RCTD 的 `spacexr` R 包可从 Bioconda 以 `r-spacexr`（当前 2.2.1）和 Bioconductor 获取：优先 `environment = { conda = "bioconda::r-spacexr=<version>" }` 或固定 R 镜像；运行时 `remotes::install_github(...)` 需要网络且不可复现。

**设置使用操作者环境运行（已接受风险）。** 创建或验证环境的命令（`conda env create -f`、`pixi install`、`python3 -m venv` 加 `pip install -r`，及其拆除/重试形式）继承 `oxo-flow` 进程的完整环境。规则 shell 不继承：它们在清空环境加固定允许列表下运行（见[规则执行环境](../commands/run.md#rule-execution-environment)），因此未声明 `envvars` 的规则无法读取环境凭据。设置有意不同：其输入是工作流作者提供的可执行内容，本来就能以操作者身份运行任意代码（sdist 构建后端、conda post-link 脚本），隐藏环境只是表面功夫；保留环境是因为 conda、pip 和 pixi 需要代理、镜像、索引和 CA 证书配置来安装任何内容。实际边界是不要运行不信任的工作流。见[环境系统参考](environment-system.md)。

**容器 shell：** 镜像提供 `bash` 时，`docker`/`singularity` 规则在容器内使用它（否则回退 `sh`）。nf-core 衍生镜像自带 bash，其脚本依赖容器默认 `sh`（通常是 dash）拒绝的 bash 特性（`set -o pipefail`、`[[ ]]`）——重新执行 shim 使这些脚本无需修改即可工作。

**容器 daemon 配置：** 规则 shell 在清空环境下运行（见 [`[engine]`——运行时磁盘压力防护](#engine-runtime-disk-pressure-guard)），本地 `docker run` / `apptainer exec` 包装器在该 shell 内执行。为使远程 docker daemon、操作者配置的镜像缓存或站点 bind mount 继续工作，选中后端为 `docker` 或 `singularity` 的规则（声明多个时按 `prefer` 顺序）会自动重新准入以下环境变量（设置时）：

- Docker CLI：`DOCKER_HOST`、`DOCKER_CONFIG`、`DOCKER_CERT_PATH`、`DOCKER_TLS_VERIFY`、`DOCKER_BUILDKIT`
- Apptainer/Singularity：`APPTAINER_CACHEDIR`、`SINGULARITY_CACHEDIR`、`APPTAINER_BIND`、`SINGULARITY_BIND`、`APPTAINER_TMPDIR`、`SINGULARITY_TMPDIR`、`APPTAINER_LOCALCACHEDIR`、`SINGULARITY_LOCALCACHEDIR`

列表按精确名称匹配，绝不是 `DOCKER_*`/`APPTAINER_*` 前缀——未来未知的凭据变量不会被意外准入——且只适用于容器规则：裸（非容器）路径的允许列表不变。规则声明的 [`envvars`](#environment-variables-envvars) 仍优先于环境副本。容器工具需要的其他内容（代理设置、私有 registry 令牌、站点变量）必须通过规则级 `envvars` 条目或操作者级 `OXO_FLOW_ENV_PASSTHROUGH` 列表提供。没有接入 `podman` 后端，因此 `PODMAN_*` 不准入。

**云作业环境：** 云规则（Kubernetes、AWS Batch、GCP Batch、Tencent Batch）不作为提交进程的 shell 命令运行。引擎只把渲染后的规则命令写入 manifest/spec（Kubernetes Job `args`、AWS Batch `containerOverrides.command`、GCP Batch runnable 或 Tencent `Task.Application.Command`），因此作业环境为：

- 容器镜像自身的 `ENV`（GCP Batch 脚本 runnable 则使用 VM 镜像环境），外加
- 规则声明的 `envvars`，它们以 `export K='V'` 行随命令传递，再加
- `sensitive = true` 配置值的 `OXO_FLOW_SENSITIVE_<n>` 引用（从后端自己的 secret 通道解析）。

提交主机的环境绝不转发：生成的请求体没有承载环境状态的 `env`/`environment` 通道（只有上述敏感值引用会创建），提交侧 CLI（`kubectl`、`aws`、`gcloud`、`tccli`）在操作者自己的进程环境中运行，该环境同样绝不写入作业。回归测试逐后端固定边界（`kubernetes_job_body_carries_no_submit_host_environment`、`aws_batch_job_body_carries_no_submit_host_environment`、`gcp_batch_job_body_carries_no_submit_host_environment`、`test_sensitive_value_never_in_tencent_batch_body`）。

**陈旧 pixi.lock 回退：** 声明 `environment = { pixi = "envs/pixi.toml" }` 的规则从 manifest 旁已提交的 `pixi.lock` 安装。固定包构建在上游消失（fetch 404/410）时，引擎从 manifest 重新求解，将新方案保存为已提交锁旁的 `pixi.lock.new`（绝不静默覆盖），并在报告中将运行环境可复现性标记为 **degraded**。采纳、包级差异警告和 `--strict-envs` 退出选项见[陈旧 pixi.lock 回退](../commands/run.md#stale-pixilock-fallback)。

**内联 conda 包列表：** 除 YAML 路径外，conda/mamba 规范可以是带 channel 的**包列表**——适合环境仅需少量固定工具的规则：

```toml
[[rules]]
name = "qc"
environment = { conda = "bioconda::fastp=0.23.4 bioconda::samtools=1.24" }
```

包之间用空白或逗号连接等价。每个包必须带 channel（`channel::name=version`）并符合严格包字符集——token 渲染为独立 `conda create` 参数，因此 shell 元字符仍被拒绝（E016）。环境名由第一个包加整个列表的内容哈希派生：相同包集合共享环境，变化集合构建新环境。不含 `::` 的规范（路径、lockfile）保留 YAML 路径语义。

**Singularity 规范形状：** `singularity` 规范可以是 **pull URI**（`docker://`、`library://`、`oras://`、`https://`）——引擎首次使用时拉取并在工作目录转换为 SIF，存在时复用——或**本地 SIF 路径**（如站点镜像库 `/data/images/bwa_0.7.17.sif`），直接使用而不拉取。不存在的本地路径以明确诊断使规则失败。集群路径（SLURM、PBS、SGE、LSF）上，pull URI 在渲染任何作业脚本之前于提交主机解析：按镜像感知方式（`OXO_REGISTRY_MIRRORS`）拉取到 `<env-cache>/<derived>.sif`（默认 `<workdir>/.oxo-flow/env-cache`，`run --cache-dir`），接受其中预暂存 SIF，或通过 `[cluster.singularity_sifs]` 映射——该 `[cluster]` 表把工作流声明的 pull URI 映射到与计算节点共享的绝对预暂存 SIF 路径（`"docker://..." = "/shared/sifs/...sif"`）。缓存目录和映射 SIF 路径必须位于计算节点共享文件系统。拉取 SIF 带 `.source.json` sidecar（声明 URI、大小、SHA-256），缓存命中时每次提交对每个唯一 SIF/规范验证一次；没有 sidecar 的预暂存 SIF 被接受，不匹配则失败关闭。单次提交中不同声明 URI 解析到同一 SIF 路径（包括映射路径与缓存派生路径并存）会失败关闭；映射目标由操作者显式指定，不做来源记录验证，改变映射不使完成规则失效。tag 可变性重要时推荐摘要固定 URI（`docker://repo/image@sha256:...`）。作业脚本执行解析后的本地 SIF 路径，因此计算节点无需 registry 访问；本地 SIF 缺失或解析失败会在提交前中止（`--skip-env-setup` 禁用提交主机拉取）。`cluster submit` 还接受 `--singularity-sif URI=PATH`。Kubernetes 将容器环境渲染为 pod 镜像（#1388）；云批处理后端不变。见[在集群上运行](../how-to/run-on-cluster.md#environment-wrapping)。

**GPU 透传（`gpus`）：** `environment = { docker = "nvcr.io/nvidia/clara-parabricks:4.4.0-1", gpus = "all" }` 通过 docker 的 `--gpus <value>`（也支持 `"0"` 或 `"device=0,1"`）把主机 GPU 设备传入容器。主机需要 nvidia-container-toolkit。没有 docker 镜像却声明 `gpus` 是验证错误——否则该 flag 会在 system/conda 后端被静默忽略。有效选择也会检查：`validate` 拒绝（`E002`）静态选中后端（作者 `prefer`、操作者偏好）不是 docker 的规范；`run`/`dry-run`/`cluster submit` 以及锁生成和 `run --locked` 在解析器的主机有效选择落到非 docker 后端（如主机能力回退）时失败关闭，因此 `gpus` 绝不会被静默丢弃。（Singularity `--nv` 透传尚未实现；目前拒绝 `gpus` 与 `singularity` 镜像组合。）

#### 具名环境组（`[env_groups]`） {#named-environment-groups-env_groups}

不必在多条规则中重复同一环境规范，可在 `[env_groups]` 中定义一次具名组，并通过 `env_group` 引用：

```toml
[env_groups.qc_env]
conda = "envs/qc.yaml"

[env_groups.align_env]
conda = "envs/alignment.yaml"

[[rules]]
name = "fastqc"
env_group = "qc_env"
input = ["raw/{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input} -o qc/"
```

使用 `env_group` 的规则继承具名组的完整环境规范。`env_group` 规范优先于内联 `[rules.environment]`；只有未设置 `env_group`（或具名组不存在）时才使用内联规范，之后是 `[defaults] environment`。

**已声明但为空**的组（`[env_groups.<g>]` 没有后端键）仍赢得选择但不贡献任何内容，因此规则静默在系统环境运行——`env list` 只将其标记为 `system`，没有其他信号。`lint` 对选择空组的每条规则报告警告 `W043`（组名看似隔离，shell 却得到裸主机）。

此优先级是执行优先级，不只是列表便利：`run`、`dry-run`、集群提交和运行监控器的 DAG 状态在调度前将胜出规范折叠到每条规则，`env list` / `env check` 调用同一解析器——因此同时声明 `env_group` 和内联 `environment` 的规则，报告**和执行**都使用组的后端。（此前列表尊重组，而执行静默使用内联规范。）Web 编辑器的规则摘要和 DAG 画布通过相同 `resolve_environment` 解析每条规则的环境，因此画布绘制运行执行的 `env_group` 后端，而不是它过去读取的失败内联规范。

**环境规范中的 `{config.<key>}`（issue #1718）。** 环境规范的每个字符串字段——`conda`、`mamba`、`pixi`、`docker`、`gpus`、`singularity`、`venv`、`modules` 条目、`conda_prefix`、`mamba_prefix`、`venv_requirements`、`prefer` 条目——都会针对实时的 `[config]` 表（含 CLI 覆盖与 profile 默认值）展开 `{config.<key>}`，无论规范来自规则内联 `environment`、`env_group` 还是 `[defaults] environment`：

```toml
[config]
ref_image = "docker://sbgenomics/bwa:0.7.17"

[env_groups.align_env]
singularity = "{config.ref_image}"

[[rules]]
name = "align"
env_group = "align_env"
# runs with singularity = "docker://sbgenomics/bwa:0.7.17"
```

原始模板保留在 `[env_groups]` / `[defaults] environment` 上（行内规则 `environment` 也会保留，直到 `apply_defaults` 将展开后的规范物化到规则上）。所有覆盖与 profile 合并都在 `apply_defaults` 之前完成，因此运行执行的生效规范始终反映最终的 `[config]` 表。与所有其他位置一致，引用 `[config]` 中不存在的键在 `validate` 以及 `run`/`dry-run` 计划期门控中都是 [E005](glossary.md#diagnostic-codes)。

### 环境变量（`envvars`） {#environment-variables-envvars}

直接向执行上下文注入规则特定环境变量：

```toml
[[rules]]
name = "deep_learning"
shell = "python train.py"

[rules.envvars]
CUDA_VISIBLE_DEVICES = "0"
PYTHONPATH = "./src"
```

此处定义的变量可供主 `shell` 命令和所有生命周期 hooks（`pre_exec` 等）使用。

### 参数（`params`） {#parameters-params}

定义用于 shell 模板的自定义变量。与全局的 `[config]` 不同，`params` 仅限单条规则，并在插值时优先：

```toml
[[rules]]
name = "count_reads"
shell = "samtools view -c -q {params.min_qual} {input} > {output}"

[rules.params]
min_qual = 20
```

### 脚本执行（`script`） {#script-execution-script}

`script` 字段允许执行外部脚本文件（Python、R 等），并自动检测解释器。

```toml
[[rules]]
name = "analyze"
script = "scripts/analysis.py --min-quality {params.q}"
interpreter = "python3" # Optional: overrides auto-detection
```

脚本文件是第一个 token；对于解释器引导的声明（`python scripts/gen.py`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`、`/usr/bin/python3 scripts/gen.py`、`python3.11 scripts/x.py`），则是解释器之后的脚本参数；其余 token（以及解释器本身）构成命令前缀/参数。文件是规则身份的一部分：引擎同时对其**内容**和路径做指纹，因此原地编辑会在下次运行重新执行规则，工作流锁固定同一摘要（漂移时为 `LOCK-008`）。对于这些静态检查，shell 展开 token（`$PWD/…`、`~/…`、`$VAR`、反引号、未加引号的通配符/运算符）、仍存在的引擎占位符，以及没有可识别脚本文件的形式（`python -m module`、内联代码）都是动态的：没有内容标签、锁固定或存在性错误。由 shell 引号或反斜杠转义的字面路径（单个 shell 词内的空格、括号和其他标点）是静态的，像其他路径一样检查/固定——与执行器锚定的 token 相同。（`$`、反引号和引擎 `{...}` 占位符即使在引号内也保守视为动态。）通配符/配置展开在运行对规则做指纹之前执行，因此展开后的逐实例脚本文件会检查内容；`validate`/`lint` 和锁看到的作者原始通配符声明无法静态解析。不存在的静态路径是计划期错误（`validate` E025，lint W045）。

执行时解释器引导声明按原样运行：声明的解释器前缀，或替换声明解释器 token 的显式 `interpreter` 覆盖（即使无法识别脚本文件，如 `python -m module`、动态路径、内联代码，也适用），调用脚本文件。捆绑 flags 的 `env -S` 分割字符串 token（如 `'python3 -u'`）完整保留，不丢弃 flags；`--workdir` 不同时，仅脚本路径 token 锚定到工作流目录（带 shell 引号的路径作为一个 shell 词），其余 token 原样作为参数传递。解释器 token 和参数绝不视为脚本路径，也不添加工作流根前缀。需要独立取值的 flags（`python -X utf8`、`python -W ignore`、`bash -o pipefail`、`perl -I lib`、`julia --threads auto`、`ruby --dump insns`、`Rscript --encoding UTF-8`、`bash --rcfile file`、`env -u NAME`）连同其值一起消费，绝不误作脚本路径。普通 `R` 的 `--file=FILE`/`-f FILE` 形式直接命名脚本文件本身，会检查并锚定其值；`Rscript` 两者都不支持，其空格分隔的 `Rscript --file FILE` 将 `FILE` 留作位置脚本（Rscript 会警告但运行），因此该形式也会检查和锚定；其他无效的 `--file`/`-f` 形式不视为脚本。Julia 的 `--project`、`--optimize`、`--debug-info`、`--min-optlevel` 只接受附加值：独立 flag 保留下一 token 作为脚本（`julia --project scripts/x.jl`、`julia --optimize scripts/x.jl`）。短 `-O`/`-g` 需要级别参数（`-O2`/`-O 2`、`-g1`/`-g 1`），因此 `julia -O scripts/x.jl` 会把路径作为级别值消费，而不解析为脚本。内联代码或模块形式（`bash -c`/`-lc`、`python -c`/`-Bc`/`-m`、`julia -m`/`--module`、`perl -e`/`-ne`）绝不视为脚本文件。选择内联代码或模块的 `env -S` 分割字符串（`'python3 -m pkg'`、`'bash -c ...'`）属于无脚本形式；分割字符串内部嵌入的脚本路径不锚定，也不静态检查。首 token 带路径但与解释器 basename 相同（`scripts/R`、`scripts/env`、`scripts/bash`）时，除非路径看起来像解释器位置（包含 `bin`/`shims` 组件或 `/opt` 路径），否则视为裸脚本路径。裸脚本保留下方检测顺序并前置解释器。无可识别脚本的形式按声明 shell 运行，不锚定、不检查存在性、不添加内容标签或锁固定。裸脚本相对 glob 会添加前缀，使 shell 在工作流根展开；`$PWD/…`、`~/…`、`$VAR` 留给 shell，不锚定。

**解释器检测顺序：**

1. 规则**显式 `interpreter` 字段**：替换声明解释器 token，保留 flags 和 `/usr/bin/env` 包装器及完整 `env -S` token；裸脚本则选择解释器前缀。
2. 元数据**自定义 `[workflow.interpreter_map]`**（仅裸脚本）。
3. 按扩展名的**内置默认值**（仅裸脚本）。

**解释器路径验证：** 加载时验证每个显式 `interpreter` 和 `[workflow.interpreter_map]` 中含分隔符的值。裸命令名（`python`、`Rscript`）允许；绝对路径必须在安全目录（`/usr/bin`、`/usr/local/bin`、`/bin`、`/opt`、`/home`、`/Users`）下。拒绝含分隔符相对路径（`./evil`、`bin/evil`）、貌似安全前缀（`/home_evil/x`、`/opt_bad/x`）、Windows 盘符/反斜杠路径及任何含 `..` 的值。拒绝值是**硬错误**：加载/验证拒绝工作流（`validate` 报告加载错误并非零退出；格式化器规则验证诊断族 `E002`），`validate`、`dry-run`、`run` 均在产生计划/命令前拒绝，包括本可因输入缺失或输出新鲜而跳过的规则。运行时构造命令再次检查，绝不静默改用自动检测解释器。

### 生命周期 Hooks {#lifecycle-hooks}

Hooks 在规则生命周期各阶段运行辅助逻辑：

```toml
[[rules]]
name = "process_data"
shell = "python process.py"
pre_exec = "mkdir -p tmp_workspace"
on_success = "echo 'Success!' | slack-notify"
on_failure = "rm -rf tmp_workspace && echo 'Cleanup done'"
retries = 3
```

- **`pre_exec`**：主命令*前*运行，失败则中止规则。
- **`on_success`**：主命令退出码 0 后运行。
- **`on_failure`**：主命令失败且所有 `retries` 耗尽后运行。

Hook 支持与 `shell` 相同的 `{config.x}` / `{input}` / `{output}` 展开。

**集群提交（issue #1599）。** `oxo-flow run --profile <name>` 将 `pre_exec` 渲染进作业脚本：位于 `envvars` 导出和 `shell_prelude` 之后、规则主体之前，在子 shell 中执行。守卫在 hook 运行*前*于 `.oxo-flow/pre_exec/<token>/<hash>` 写 `.started`，仅在成功后写 `.ok`；任何失败（包括 `exec` 替换 shell、`trap - EXIT; false` 或信号杀死）都会留下没有 `.ok` 的 `.started`，并在规则运行前中止作业（与本地执行器一致的 fail-fast；多行 hook 子 shell 保持 `set -e`）。标记按每次提交 token 为键，规则结算后移除，因此陈旧标记绝不会抑制日后合法的 `on_failure`。调度器结算规则时，`on_success` / `on_failure` 在提交主机运行：`Success` 触发 `on_success`，`Failed` / `TimedOut` 触发 `on_failure`，`Cancelled` / `Skipped` 都不触发。`pre_exec` 失败表示规则从未开始，因此结算步骤抑制 `on_failure`（与本地一致）。中断（Ctrl-C / SIGTERM / SIGHUP）将被取消的在途规则记录为 `Failed`（`interrupted by <signal>`）并各触发一次 `on_failure`；轮询超时同样记录为 `Failed`（`poll timeout exceeded`）并各触发一次。结算期规则和工作流 hooks（`on_success` / `on_failure` / `on_complete` / `on_error`）均为 best-effort（失败或超时仅警告）。独立 `oxo-flow cluster submit` 只渲染脚本：应用 `shell_prelude`、相同未绑定占位符门禁和逐提交标记 token；接受 `pre_exec`（嵌入脚本），但在计划期**拒绝** `on_success`/`on_failure` 并指出规则和字段，而不是在调度器上静默丢弃；工作流级 `on_complete`/`on_error` 同样拒绝。

Hooks 与规则 shell 一样有界：stdout/stderr 通过相同有上限收集器捕获（喋喋不休的 hook 不再能无限增长引擎内存），每个 hook 都有超时——默认 300 秒，可用 `OXO_FLOW_HOOK_TIMEOUT_SECS` 覆盖（无效或 `0` 回退默认）。`pre_exec` 超时中止规则（与失败相同）；结算期规则级和工作流级 hooks 超时仅警告，因为它们是 best-effort。集群作业脚本中的内联 `pre_exec` 在作业 shell 自身内运行，由调度器/作业控制时间——CLI hook 超时不单独适用，集群 `pre_exec` 没有集群侧超时。

**输出验证：** 规则 shell 以退出码 0 成功后，oxo-flow 验证所有声明 `output` 文件存在。任一输出缺失时（例如多步 shell 清理掩盖了早期工具失败），规则视为**失败**（退出码哨兵 `-1`），运行 `on_failure` 而非 `on_success`。这防止静默损坏规则被检查点记为“完成”并在恢复时跳过。

---

### 资源（扩展） {#resources-extended}

需要 GPU、磁盘或时间限制的规则，请使用 `resources` 子表：

```toml
[[rules]]
name = "gpu_task"
input = ["data.h5"]
output = ["model.pt"]
shell = "python train.py"

[rules.resources]
threads = 8
memory = "64G"
gpu = 1
disk = "200G"
time_limit = "48h"
```

声明的 `disk` 需求在运行开始前对照工作目录空闲空间检查——不足时打印警告（运行继续；警告旨在避免长作业在流水线中途失败）。

| 字段 | 类型 | 示例 | 描述 |
|---|---|---|---|
| `threads` | Integer | `8` | CPU 线程数 |
| `memory` | String | `"16G"` | 内存分配 |
| `gpu` | Integer | `1` | GPU 数——映射到集群调度器指令，但本地执行器**仅作元数据**，除非运行通过 `--max-gpus` / `OXO_FLOW_MAX_GPUS` 启用本地 GPU 容量（见[本地 GPU 容量](#local-gpu-capacity)）；`lint` 报告 W044 |
| `disk` | String | `"200G"` | 本地磁盘空间 |
| `time_limit` | String | `"48h"` | Wall-time 上限 |
| `partition` | String | `"gpu"` | 提交的 HPC 分区/队列。必须是单一 token：非空，不含控制/ANSI 转义字符，不含空白或逗号，且不以 `-` 开头（加载时拒绝，issue #1794） |
| `groups` | Table | `{db_conn = 1}` | 资源组消耗跟踪 |
| `numa_node` | Integer | `0` | 通过 `numactl` 将命令固定到特定 NUMA 节点（任一规则设置此值或 `numa_pin` 时在运行开始发现拓扑；见[NUMA 固定](#numa-pinning)） |
| `numa_pin` | Bool | `true` | 按规则内存请求自动选择最佳 NUMA 节点，并用 `numactl` 包装命令 |

---

## 资源管理 {#resource-management}

### 声明与强制 {#declaration-vs-enforcement}

本地执行把声明视为**调度约束**，而非 OS 级隔离：引擎按资源池准入规则，使并发规则不超过声明量，但不用 cgroup 包装规则来强制声明。HPC/集群后端把声明转换为调度器指令，由调度器强制。

**本地调度器强制：**

- `threads`——规则生命周期内从池预留。池容量为检测 CPU 数（感知 affinity/cgroup），或设置后的 `--max-threads` / `[resource_budget] max_threads`。合计预留超池的两条规则不一起运行。
- `memory`——同样预留（无 `memory` 的规则预留 0）。池容量为检测 RAM + swap，并钳制到 cgroup 内存上限；或设置后的 `--max-memory` / `[resource_budget] max_memory`。声明内存合计超池的规则不一起运行。
- 通过 `resources.groups` 消费的 `[resource_groups]`——硬容量池：超过声明 `max` 的请求快速失败，满载时 `wait` 策略排队（等待队列严格 FIFO——优先级老化只排序就绪列表，不排此队列）或失败。这是内置池未建模的可消耗资源的强制机制。
- `gpu` / `gpu_spec`——**仅在运行选择启用** `--max-gpus N`（或 `OXO_FLOW_MAX_GPUS=N`）时：容量池限制并发运行规则最多持有 `N` 个 GPU 单元。需求为 `max(resources.gpu, resources.gpu_spec.count)`，预留为 `min(demand, N)`，因此超容量规则预留整个池并独占运行（见[本地 GPU 容量](#local-gpu-capacity)）。
- `time_limit`——截止时杀死规则进程树（先 SIGTERM，宽限期后 SIGKILL），规则以超时诊断失败。

大于整个池的请求在准入时钳制到池容量，使规则独占运行，而不是与会超池的邻居并行。声明是调度预留，不是硬上限：工具消耗超过声明的内存仍可能被 OS OOM 杀死。

`run`/`dry-run` 打印的容量建议是独立的主机适配检查，不是调度器判定：它将每条规则的声明线程和内存对照 `num_cpus::get()` 的 CPU 数及 `sysinfo` 的主机总 RAM，而不是执行器池上限。它不应用 `--max-threads`/`--max-memory` 或 `[resource_budget]` 上限，内存数字也不含池的 swap 和 cgroup 调整。因此两者可能不一致：`num_cpus::get()` 报告至少 8 线程的主机上，`--max-threads 4` 下的 8 线程被钳制到池并独占运行，没有建议；8G RAM + 8G swap 且无更紧 cgroup 限制（池保持 16G）的主机上，9G 会打印主机 RAM 警告，却仍可与 6G 规则并行。建议仅作主机适配提示；池才是调度事实。

**默认本地不强制：**

- `gpu` / `gpu_spec`——运行未设置本地 GPU 容量时，本地路径的 GPU 声明只是元数据，不控制派发也不串行化 GPU 规则（本地执行器在规则启动时警告，`lint` 报告 `W044`）。通过 `--max-gpus N` / `OXO_FLOW_MAX_GPUS=N` 启用容量强制，或声明 `[resource_groups.<pool>]` 池并经 `resources.groups` 消费，或通过映射 GPU 指令的集群 profile 运行。
- `disk`——运行前对照工作目录卷检查（不足打印警告），并由 `[engine]` 磁盘压力防护监控；绝不是逐规则预留或调度器指令。
- `partition`——用于集群选择，本地执行器忽略。加载时与 profile `partition` 同样验证（普通分区/队列 token：非空，不含控制/ANSI 转义字符，不含空白或逗号，且不以 `-` 开头）；见下文 `[cluster]` 节。
- `numa_node` / `numa_pin`——用 `numactl` 包装命令应用（CPU/内存放置），不是调度预留。

**HPC 集群：**

- 资源转换为调度器指令（SLURM、PBS、SGE、LSF、k8s、AWS Batch）。GPU 映射因后端而异：SLURM/PBS/SGE 优先 `gpu_spec`，LSF 只读 `resources.gpu`（仅有 `gpu_spec` 的规则警告且不渲染指令），Kubernetes/AWS Batch 优先 `resources.gpu`，回退 `gpu_spec.count`。GCP Batch 生成器省略 allocation-policy accelerator 字段，Tencent Batch API 无 GPU 字段——见[执行后端](execution-backends.md#gpu-mapping)。
- 调度器强制限制——请求超过分配量的作业失败。
- 无提交主机容量警告：作业在调度节点运行，提交主机 RAM/线程数不是相关上限。

### 本地 GPU 容量 {#local-gpu-capacity}

GPU 声明有三种不同含义，绝不能混淆：

1. **集群声明**——`resources.gpu` / `resources.gpu_spec` 渲染后端调度器指令（见上文逐后端映射），调度器分配实际设备。
2. **本地调度需求**——**可选**。`oxo-flow run --max-gpus N`（或 `OXO_FLOW_MAX_GPUS=N`；flag 优先）将声明变为容量约束：并发运行规则最多持有 `N` 个 GPU 单元。需求为 `max(resources.gpu, resources.gpu_spec.count)`——两个字段是替代拼写，绝不相加——预留为 `min(demand, N)`。需求超 `N` 的规则预留整个池并独占运行。成功、失败和取消时释放都贷记已存预留。预留时通过 `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` 将规则固定到最低空闲逻辑设备索引（`0..N-1`）；规则显式 `envvars` 优先。固定覆盖主机进程后端（`system`、`conda`、`mamba`、`pixi`、`venv`、`modules`）和继承主机环境的 Singularity/Apptainer。Docker 不转发这些变量，由自身 `environment.gpus` 控制设备暴露。未设置或 `0` 禁用池（历史元数据行为），显式 `--max-gpus 0` 覆盖环境值；本地路径上非数字或负数 `OXO_FLOW_MAX_GPUS` 是硬错误。池**仅本地**（`run --profile` 警告并忽略 flag/env，不解析环境，GPU 指令不变）且**逐运行**（两个独立 `oxo-flow run` 进程不协调；那需要主机 daemon）。
3. **Docker 透传**——`environment.gpus` 与调度无关：为容器运行时渲染 `docker run --gpus <value>`，本地池不将其计为需求。

本地池**不**枚举物理 GPU，也不隔离设备内存/计算。设备分配是逻辑的：预留槽映射到可见性索引，假设主机暴露至少 `N` 个设备且工具遵循 `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES`。厂商拓扑枚举并非普遍可用（NVML 仅 NVIDIA；AMD/Intel 提供 CLI/sysfs；Apple 无可见性环境），因此引擎不假装管理物理设备——见
[LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md).

### 成本预算（`[resource_budget] max_cost`） {#cost-budget-resource_budget-max_cost}

`[resource_budget]` 还可携带可选支出上限，将资源账本从记账变为强制。运行累计成本达到声明金额时，`max_cost` 停止调度**新的**就绪规则——绝不杀死或回滚已在途规则。

```toml
[resource_budget]
max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001, gb_second_rate = 0.00002 }
```

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `amount` | Number | 是 | 以 `currency` 计的支出上限，必须 > 0 |
| `currency` | String | 是 | 非空标签（类 ISO，如 `"USD"`）。仅做**相等**比较——不做汇率转换 |
| `cpu_second_rate` | Number | 否 | 每累计 CPU 秒成本 |
| `gb_second_rate` | Number | No | 每累计 GB 秒成本（逐规则求和 `max_rss_bytes / 1e9 * wall_time_secs`） |
| `on_unknown` | String | 否 | 无法计算累计值时的行为——`"refuse"`（默认，失败关闭）或 `"report"`。任何其他值都在校验时被拒绝（加载时配置错误，指明两个合法取值），绝不会被静默当作 `"report"` |

声明 `max_cost` 时至少一个费率存在且**严格为正**。`0` 费率可与正费率*并存*（该指标贡献 `0`），但缺失费率表示该指标**不定价**；只有 `0` 费率的预算被拒绝——它永远累计为 `0`，绝不会触发。整张表在加载时校验（与 `max_threads`/`max_memory` 相同），因此 `validate`、`lock`、`lint`、`run`、`dry-run`、集群路径和 Web 准入都以相同消息拒绝畸形的预算。`max_cost` 内的未知键（内联表、点分键或 `[resource_budget.max_cost]` 子表）与其他表一样以 `E017` 和拼写建议被拒绝。

成本按用户声明费率计算——绝不使用供应商账单——仅针对本次调用实际执行的规则：

```text
accrued = cpu_second_rate * sum(rule.cpu_seconds)
        + gb_second_rate   * sum(max_rss_bytes/1e9 * wall_time_secs)
```

**未知绝不是零。** 配置费率依赖的指标被任一执行规则漏报时，累计值为 `null`（绝不是 `0`），并列出问题规则。预算运行随后拒绝（`on_unknown = "refuse"`，默认失败关闭），或继续运行并报告无界残余（`on_unknown = "report"`）。`"report"` 下累计值未知时上限**不**约束——运行继续派发，完成时未知残余呈现在运行摘要（`--json` 的 `cost_budget`，含 `accrued: null`、`unknown_rules`、`on_unknown: "report"` 和 `pending_ready: []`）、列出问题规则的 `Cost budget:` 控制台行，以及账本的 `cost_accrual` 中——因此绝不静默忽略，也不强制。预算与规则自报成本的币种不一致**始终**失败关闭。

强制发生在调度器派发门禁——与磁盘压力防护扣留新工作的位置相同：

- `accrued >= limit`（或 `refuse` 下累计值未知）时不派发新的就绪规则。在途规则运行完成，不被杀死或回滚。
- 没有在途规则且不能派发新工作时，运行以结构化状态 `cost_budget_exceeded` 可观察地中止——形状与磁盘压力 Hold 中止相同：保存检查点，消息指出方法、累计值（或“未知”）、上限和未知残余，然后非零退出。锁存的预算停止优先于 DAG 死锁诊断（与磁盘压力 Hold 完全相同）：剩余规则阻塞于失败上游的预算运行以预算结果结束，绝不会误报“Deadlock detected”。
- 运行**最后**结算时突破上限不会遗留任何东西：运行按自身计数结束（`completed` 或 `failed`），但 `--json` 摘要携带 `cost_budget` 详情（最终累计值对上限），控制台大声提示——终态突破在本地或集群路径都绝不隐形。
- 在 `on_unknown = "report"` 下完成且累计值未知的运行携带同一 `cost_budget` 详情（`accrued: null`、`pending_ready: []`），并打印列出问题规则的 `Cost budget:` 行；其状态与退出码仍由运行自身计数决定。
- 没有 `max_cost` 的工作流行为与以前字节一致。
- 集群路径（`run --profile`）强制相同累计值，并在上限处停止新提交。其成本停止由驱动自身携带门禁消息的错误识别——锁存上限后出现的 deadline/stall 失败保留真实身份，绝不会重标为预算停止。

操作说明见[资源预算](../how-to/resource-tuning.md#resource-budgets)，账本呈现的 `budget` / `cost_accrual` 字段见
[`report` → Resource ledger](../commands/report.md#resource-ledger-resource-ledger)
。

### 平台检测 {#platform-detection}

| 平台 | 线程检测 | 内存检测 |
|---|---|---|
| Linux | `num_cpus` crate | `sysinfo` crate |
| macOS | `num_cpus` crate | `sysinfo` crate |

### 验证警告 {#validation-warnings}

规则声明资源超过系统容量时，oxo-flow 在验证期间警告但不阻止执行：

```
⚠️  rule 'bwa_align' requests 128 threads but system has 64 (will oversubscribe)
⚠️  rule 'big_sort' requests 128GB but system has 32GB (may OOM)
```

这允许测试或用户自知情况下的有意超售。

### 清理行为 {#cleanup-behavior}

oxo-flow 自动清理临时输出：

| 场景 | 清理 |
|---|---|
| 成功 + `temp_output` | 保留——不运行成功路径清理；希望运行后删除请标记 `temporary = true` |
| 失败 + `temp_output` | 清理，防止陈旧部分文件 |
| 失败 + 声明 `output` | 删除失败尝试创建的部分输出；**所有**先前存在的声明输出移到 `<name>.oxo-failed`（无论修改与否——否则旧时代的陈旧文件会以 `File exists` 错误阻止已记录失败安排的重执行） |
| Transform `cleanup=true` | 整次运行成功完成后清理 chunk 文件（失败运行保留供调试）。map 规则像 `temporary` 输出一样记录 tombstone：重跑在 combine 保持完成时跳过它们，combine 再次需要时通过 cascade-up 重新生成 |
| 成功 + `temporary = true` | 所有依赖规则完成后删除输出；检查点记录 tombstone，使日后需要输出的运行先重新生成规则（惰性 cascade-up）。叶规则（无依赖）保留输出。配置 `[engine]` 阈值时，此运行后删除只在运行结束时空闲空间低于 `reclaim_free_disk` 时触发——磁盘充裕时保留输出，使日后运行跳过生产者（见 [engine] 说明）。`output_pattern` 规则按记录实例删除（仅实际运行并完成的具体路径）；无法展开的模式会发出指出规则的警告，而不是静默 no-op。依赖尚未完成时保留输出，并警告指出规则及待处理依赖——日后运行（或恢复）在依赖完成后清理 |

`temporary` 用于完整中间产物（如仅保留到队列级调用者完成前的数 GB 逐样本 BAM）：删除感知检查点，因此普通重跑跳过规则且**不会**重新生成文件——只有依赖真正需要时才恢复。

**失败规则输出失效。** 写入中途失败的规则绝不能留下被新鲜度门禁误认为完成的输出。执行前引擎快照每个声明输出的存在性和 mtime；规则失败时（非零退出、超时或退出 0 但缺输出），声明输出失效：删除尝试期间创建的文件，所有先前存在的声明输出移到 `<name>.oxo-failed`——无论修改与否。记录的失败安排重执行，声明路径残留陈旧文件会在脚本内阻断重跑（`ln: File exists`、`mv: cannot move ... File exists`）；移开保留可恢复性，`protected_output` 仍是必须跨任何失败幸存文件的逃生舱。下次运行会重新执行规则，而不是按已是最新跳过。注意这覆盖引擎观察到的失败；规则中途 `SIGKILL` 仍可能留下输出，因为清理代码未运行——此情况用 `--rerun` 逃生。

### 超时强制 {#timeout-enforcement}

Unix（Linux、macOS）上，超时杀死遍历规则**进程子树**而非进程组——规则有意在运行进程组内运行（“一次运行 = 一个进程组”），引擎通过 sysinfo 快照父→子链接， deepest-first 逐个向后代发信号：整棵子树 SIGTERM，10 秒宽限轮询幸存者，重新扫描窗口期间新生成的后代，然后对剩余者 SIGKILL：

```toml
[rules.resources]
time_limit = "4h"  # SIGTERM → grace → SIGKILL escalation after 4 hours
```

### GPU 规范 {#gpu-specification}

详细 GPU 要求：

```toml
[rules.resources.gpu_spec]
count = 2
model = "A100"           # SLURM: --gres=gpu:a100:2
memory_gb = 40           # SLURM: --mem-per-gpu=40G
compute_capability = "8.0"  # For filtering (not scheduler directive)
```

注意：PBS/SGE GPU 语法因站点而异，站点特定 flags 请用 `extra_args`。

本地执行器默认将 GPU 声明视为**元数据**：未选择启用时既不控制派发也不串行化 GPU 规则（`lint` 报告建议 `W044`，本地运行在规则启动时警告）。传入 `--max-gpus N`（或 `OXO_FLOW_MAX_GPUS=N`）将声明变为本地**容量池**：需求为 `max(resources.gpu, resources.gpu_spec.count)`，每个准入规则通过 `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` 固定到不同逻辑设备索引（显式 `envvars` 优先）。这是容量加尽力固定，不是内存/计算隔离；Docker 不转发变量，主机进程后端和 Singularity/Apptainer 会转发。调度器映射指令请用集群 profile，具名本地池请用 `[resource_groups]` + `resources.groups`。见[本地 GPU 容量](#local-gpu-capacity)。
后端映射有所不同：SLURM/PBS/SGE 在存在 `gpu_spec` 时优先使用它（否则回退到 `resources.gpu`），LSF 只读取 `resources.gpu`（仅有 `gpu_spec` 的规则会收到警告且不渲染指令），Kubernetes/AWS Batch 则优先使用 `resources.gpu`（回退到 `gpu_spec.count`）。包括 GCP Batch 和 Tencent Batch 省略项在内的完整后端覆盖见
[execution backends](execution-backends.md#gpu-mapping).

### 资源提示 {#resource-hints}

精确需求未知时提供估算提示：

```toml
[rules.resource_hint]
input_size = "medium"     # small (~1GB), medium (~10GB), large (~100GB), xlarge (~500GB)
memory_scale = 2.0        # Estimated memory = input_size × scale
runtime = "slow"          # reserved: parsed, but not consumed by the scheduler — `lint` flags it with W037
io_bound = true           # reserved: parsed, but not consumed by the scheduler — `lint` flags it with W037
```

内存估算公式：`estimated_mb = input_size_mb × memory_scale`。`runtime` 和 `io_bound` 是保留调度器旋钮：当前只消费 `input_size` 和 `memory_scale`，`lint` 以 `W037` 标记两个保留项的每次使用。强制上限请声明 `resources.time_limit` / `resources.memory` / `resources.threads`。

### NUMA 固定 {#numa-pinning}

多 socket 主机上，规则可固定到 NUMA 节点，使内存带宽保持为运行作业的核心本地：

```toml
[[rules]]
name = "bwa_align"
# ...
[rules.resources]
numa_pin = true          # auto-select the node with the most free memory
# or: numa_node = 0      # pin to an explicit node id
```

- 任一规则设置 `numa_pin` 或 `numa_node`，或 `[engine]` 设置 `numa_aware = true`，会在运行开始时触发硬件拓扑发现（Linux sysfs / macOS sysctl）。
- 执行时用 `numactl --cpunodebind=<node> --membind=<node>` 包装命令。节点为显式 `numa_node`，或自动选择：第一个内存满足规则请求的节点，回退到内存最多的节点（最后用节点 `0`）。
- 拓扑发现仅限 Linux/macOS；其他平台跳过包装器。

---

## 脚本执行 {#script-execution}

`shell` 命令通过 `bash` 运行（缺少时回退 `sh`），因此规则 shell 支持 bash 特性——花括号展开、`[[ ]]` 条件、进程替换、`$(( ))` 算术。

### Script 字段 {#script-field}

执行脚本文件，而非（或同时执行）shell 命令：

```toml
[[rules]]
name = "analysis"
input = ["data.csv"]
output = ["results.json"]
script = "scripts/analyze.py"  # Auto-detects interpreter from extension
```

同时定义 `shell` 和 `script` 时顺序执行：**先 shell，后 script**。

```toml
[[rules]]
name = "qc_and_report"
shell = "fastqc {input} -o qc/"
script = "reports/qc_report.qmd"  # Runs after shell completes
```

### 解释器检测 {#interpreter-detection}

oxo-flow 根据脚本文件扩展名自动检测解释器：

| 扩展名 | 解释器 | 说明 |
|---|---|---|
| `.py` | `python` | Python 脚本 |
| `.R` / `.r` | `Rscript` | R 脚本 |
| `.jl` | `julia` | Julia 脚本 |
| `.sh` / `.bash` | `bash` | Shell 脚本 |
| `.pl` | `perl` | Perl 脚本 |
| `.rb` | `ruby` | Ruby 脚本 |
| `.qmd` | `quarto render` | Quarto 文档 |
| `.Rmd` / `.rmd` | `quarto render` | R Markdown |
| `.ipynb` | `jupyter nbconvert --to notebook --execute` | Jupyter notebook |
| `.smk` | `snakemake` | Snakemake 工作流 |
| `.nextflow` | `nextflow run` | Nextflow 脚本 |
| `.wdl` | `miniwdl run` | WDL 工作流——**委托执行，非 WDL 互操作**：规则像其他工具一样调用 `miniwdl` 二进制；oxo-flow 不解析也不生成 WDL（见 `LIMITATIONS.md`） |

### 显式解释器覆盖 {#explicit-interpreter-override}

使用 `interpreter` 字段覆盖自动检测：

```toml
[[rules]]
name = "custom_python"
script = "analyze.py3"
interpreter = "python3.11"  # Override default python
```

### 自定义解释器映射 {#custom-interpreter-map}

在工作流级配置自定义解释器映射：

```toml
[workflow]
name = "pipeline"

[workflow.interpreter_map]
".m" = "octave"        # MATLAB/Octave
".sas" = "sas"         # SAS
".do" = "stata-mp"     # Stata
".stan" = "cmdstan"    # Stan
```

---

## 其他规则字段 {#additional-rule-fields}

### 输出管理 {#output-management}

| Field | Type | Description |
|-------|------|-------------|
| `temp_output` | Array | 规则失败时清理的临时制品；成功时保留（见清理行为） |
| `protected_output` | Array | 引擎在失败时绝不删除或移走的输出；`clean` 也拒绝处理它们。支持精确路径、`{wildcard}` 模式和 shell glob（见上方规则字段表） |
| `temporary` | Boolean | 整次运行完全成功且所有依赖项均完成后删除规则输出（墓碑标记 + 惰性重新生成；叶规则保留输出） |

```toml
[[rules]]
name = "align"
output = ["aligned/{sample}.bam", "aligned/{sample}.bam.bai"]
temp_output = ["aligned/{sample}.tmp.bam"]  # Cleaned if the rule fails; kept on success
temporary = true                             # Delete aligned/*.bam once all callers finish
```

#### 目录输出 {#directory-outputs}

目录是合法输出——以末尾斜杠（或裸目录名）声明。规则写入该目录的一切都视为已生产，这是捕获 `multiqc_data/`、`multiqc_plots/` 等工具生成旁目录的惯用方式：

```toml
[[rules]]
name = "multiqc"
output = [
    "results/multiqc/multiqc_report.html",
    "results/multiqc/multiqc_data/",
    "results/multiqc/multiqc_plots/",
]
```

声明目录有两个原因：下游规则和报告看到整个目录可用；执行器在 shell 退出后检查声明输出——退出 0 但声明输出（文件或目录）缺失的规则标记为**失败**。反之，不要声明 shell 仅用作临时区的目录：规则重跑时重建的未声明目录会在恢复时丢失。

### 执行控制 {#execution-control}

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `depends_on` | Array | — | 显式规则依赖（不从文件推断） |
| `localrule` | Boolean | `false` | 将规则固定到本地执行 — 集群路径拒绝提交（在任何提交前快速失败并指出规则） |
| `checkpoint` | Boolean | `false` | 启用检查点重入（要求 `checkpoint_manifest`；规则不得使用 `{sample}`/`{group}`） |

**DAG 边推断**——规则的 `input` 路径与另一规则 `output` 路径匹配时形成边，覆盖所有输入形式：模板路径、`expand_inputs` 模式（运行时展开的具体路径和模板级图中的原始模式——因此 MultiQC 式聚合器即使在不带 `--expanded` 的 `graph -f dot` 中也连接到贡献者）、glob 模式（`raw/*.fastq.gz`）和目录输入（写入该目录下的每个生产者）。相同目录匹配决定缺失来源、就绪、validate 和 lint 检查：目录输入（`qc/`、无扩展名路径或声明的 `{ path = ..., pattern = ... }` 输入）在任一规则声明其下输出时即满足，即使新工作目录中目录尚不存在。目录输入由任一上游规则声明其下输出满足；使用方自身写回输入目录的输出不满足，除非上游也声明同一共享路径。占位符名称不同但模板相同（相同位置仅通配符名不同）的输入仍连接（`bqsr/{experiment}/{experiment}.bam` 匹配 `bqsr/{sample}/{sample}.bam`）——最终比较前每个 `{...}` 占位符规范化为 `{}`。形状或任何字面段不同的模板绝不连接。声明**相同**输出字符串的规则（共享 bins/staging 目录，如两个 assembler 变体写入同一 `GenomeBinning/<tool>/bins`）连接**所有**生产者：共享路径的每个使用方都排在每个写入者之后。文件无法表达的排序仍可用 `depends_on`，重复边去重。

```toml
[[rules]]
name = "setup"
shell = "mkdir -p results"
depends_on = []  # Run first, before file-based dependencies

[[rules]]
name = "local_only"
shell = "echo 'local task'"
localrule = true  # never submitted by cluster paths; run this workflow via `oxo-flow run`
```

### 输入分组（`input_groups`） {#input-groups-input_groups}

将一个样本（或任意模式键）的多个文件分组为**单个**逐键规则实例，其 `{input}` 渲染全部文件——Nextflow `groupTuple` 模式。支持 lane 合并（一步 `cat` 样本各 lane）、文库合并和逐样本多文件目录步骤。

```toml
[[rules]]
name = "lanemerge"
input_groups = [
    { pattern = "results/adapterremoval/{sample}_{lane}_R1.fastq.gz",
      group_by = "sample",
      keep = "lane" }
]
output = ["results/merged/{sample}_R1.fastq.gz"]
shell = "cat {input} > {output}"
```

- `pattern`——带 `{wildcard}` 占位符的路径 glob，相对工作流文件目录（与 `sample_pattern` 相同根目录）。`{wildcard}` 之外的裸 `*` 是**段内 glob**：`raw/{sample}_*_R1.fastq.gz` 无需枚举 lane 名即可分组样本所有 lane 文件——CAT_FASTQ 形状，逐样本文件数事先未知且 `[[values]]` 表无法列出。`**` 是**跨段递归**：`raw/{sample}/**.fq` 分组样本任意深度的所有 fq。惯用 `**/` 形式也匹配零目录（`raw/**/{sample}.fq` 以空 star 值匹配 `raw/S1.fq`），`**` 模式内的 `{wildcard}` 固定为单段——递归 star 而非组键吸收额外路径组件。无 star 模式中，`{wildcard}` 按设计可跨分隔符（`\S+`）；段局部性只适用于裸 `*` 和 `**` 模式。
- `group_by`——命名各组的通配符，每个发现组值创建一个实例。也可为 metadata 列 `group_by = "meta.<column>"`——见下文。
- `keep`——可选限制：哪些**其他**模式通配符绑定到组**第一个**（排序后）文件，并作为 `{wildcard}` 用于 `output`/`shell`。省略 = 所有其他通配符。接受字符串或字符串数组。`group_by = "meta.<column>"` 时不允许（metadata 分组实例只绑定列名）。
- `{input}`——组全部匹配文件，以稳定排序顺序用空格连接（按路径排序；第一个文件提供 `keep` 绑定，因此结果绝不依赖 readdir 顺序）。
- `{input_group.<wildcard>}`——逐组捕获值列表（空格连接），如 `{input_group.lane}` 渲染 `L1 L2`。这是**列表**：用于 shell 循环/命令，不作单一路径。
- 文件在**计划期**从两个来源发现：工作流根下已有磁盘文件，以及上游规则的字面输出——因此文件中先声明的生产者规则（如逐 `{sample}_{lane}`）直接流入组 `{input}`，DAG 边由这些计划期已知路径推断。
- 普通 `input` 条目可共存：组文件先渲染，声明输入追加到 `{input}` 之后。
- 零文件的组键**不实例化任何内容**——该键规则跳过并警告（无实例 = 无需运行）。
- 工作流声明样本域（`[[sample_groups]]`、`sample_pattern` 或 `[[pairs]]`）时，`group_by = "sample"` 组键必须在该域内——域外键修剪并警告。值为声明样本下划线后缀形式（声明 `S1` 的 `S1_REP1`）的键保留：复制后缀按 base id 折叠，与组模式自身约定相同。

v1 约束：每条规则最多**一个** `input_groups` 条目；`pattern` 支持 `**` 递归（裸 `*` 限单段；`**/` 也匹配零目录）；生产者必须声明在其 `input_groups` 使用方**之前**；`keep` 绑定仅来自第一个排序文件（每个文件的逐组值仍可通过 `{input_group.*}` 获取）；`pattern` 中 `{config.x}` 按工作流配置解析。输出为目录模式（如 `results/star/{sample}/`）的生产者只向候选池贡献目录路径本身——其中文件不匹配 `input_groups` 模式（要分组请将生产者文件声明为输出）。**绝对**模式（`{config.x}` 覆盖使展开后的模式为绝对路径，issue #425）会匹配共享其字面目录前缀的生产者输出——生产者输出模板从同一绝对 `out_dir` 展开的常见形态（issue #1675）——并将绝对路径写入 `{input}`；该前缀之外的生产者输出永不匹配。

```toml
# A multiqc-style aggregator over grouped files: one instance per
# sample, receiving every fastQC zip of that sample.
[[rules]]
name = "multiqc"
input_groups = [
    { pattern = "qc/fastqc_{sample}_{replicate}.zip", group_by = "sample" }
]
output = ["qc/multiqc_{sample}.html"]
shell = "multiqc {input} -o qc -n {output}"
```

#### 按 metadata 列分组 {#grouping-by-metadata-column}

`group_by = "meta.<column>"` 按 [`metadata_file`](#sample-metadata-metadata_file) 列值而非模式通配符分组匹配文件——即 ChIP-seq 多抗体模式：多个样本 BAM 携带相同抗体，希望每个抗体一次 peak calling：

```toml
[workflow]
metadata_file = "samples.tsv"   # sample  antibody
#                                S1       H3K27ac
#                                S2       H3K27ac
#                                S3       Input

[[rules]]
name = "peaks"
input_groups = [
    { pattern = "results/mapping/{sample}.bam", group_by = "meta.antibody" }
]
output = ["peaks/{antibody}.bed"]
shell = "macs2 callpeak -t {input} -n {antibody} --outdir peaks && echo {input_group.sample}"
```

- 每个不同列值一个实例：`peaks_H3K27ac` 接收 `results/mapping/S1.bam results/mapping/S2.bam`，`peaks_Input` 接收 `results/mapping/S3.bam`。
- 组键绑定在**列名**（`{antibody}`）下，而非 `{sample}`——metadata 分组实例没有单一样本。行中列值为空的文件跳过。
- 输出不得引用模式通配符（输出中的 `{sample}` 是计划期错误）；逐组样本名仍可通过 `{input_group.sample}` 获取。
- `group_by = "meta.<column>"` 时拒绝 `keep`——列名是实例唯一绑定。

### 重试配置 {#retry-configuration}

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `retries` | Integer | 0 | 自动重试次数 |
| `retry_delay` | String | — | 重试间隔（`"5s"`、`"30s"`、`"2m"`） |

```toml
[[rules]]
name = "network_task"
shell = "curl https://api.example.com/data"
retries = 3
retry_delay = "30s"
```

### 输入/输出提示 {#inputoutput-hints}

| Field | Type | Description |
|-------|------|-------------|
| `ancient` | Array | 不参与新鲜度跟踪和输入清单的输入 — 绝不触发重新执行 |
| `format_hint` | Array | 已解析但引擎**尚未使用**（计划用于 I/O 优化）；`oxo-flow lint` 以 **W038** 标记每次使用 |
| `pipe` | Boolean | 为远程输入将规则默认设为 `staging_mode = "stream_fifo"`（真实 FIFO 流式传输）；显式 `staging_mode` 优先 |
| `checksum` | String | `"sha256"` 或 `"md5"` — 无需 `--provenance` 即可记录规则输出校验和（带算法前缀）；新鲜度门控和 `provenance verify` 使用记录的算法重新验证 |

```toml
[[rules]]
name = "align"
input = ["reads/{sample}.fastq.gz", "ref/hg38.fa"]
ancient = ["ref/hg38.fa"]  # never triggers rebuild, however new the file is
# format_hint is accepted but has no effect yet — `oxo-flow lint` flags it
# with W038; `pipe = true` selects stream_fifo staging for remote inputs
```

### 组织 {#organization}

| Field | Type | Description |
|-------|------|-------------|
| `tags` | Array | 分类标签（`["qc", "alignment"]`） |
| `extends` | String | 继承设置的基础规则 |

```toml
[[rules]]
name = "align_default"
tags = ["alignment", "production"]

[rules.resources]
threads = 8
memory = "32G"

[[rules]]
name = "align_fast"
extends = "align_default"  # Inherits threads, memory, tags

[rules.resources]
threads = 16  # Override inherited value
```

`extends` 链可多级：先解析基础规则，孙规则获得父级仅继承的值。基础规则可在 `[[include]]` 文件中；include 声明 `namespace` 时，同模块内规则的 `extends` 引用自动限定（`base` → `<namespace>::base`）。解析在加载时发生——可用 `[[include]]` 源合并之后、验证/DAG 构建/检查点逐规则指纹派生之前。CLI（`run`/`dry-run`/`validate`/`graph`）从磁盘解析 include；Web API 在创建运行（`POST /api/runs`）时解析暂存 `include_files`，单文档 parse/validate 端点只接受一份 TOML 文本——位于其不可见文件中的基础规则是加载错误，绝不会静默缺失。

### 优先级与目标选择 {#priority-and-targeting}

| Field | Type | Description |
|-------|------|-------------|
| `priority` | Integer | 执行优先级（越高越先运行；默认 0） |
| `target` | Boolean | 默认目标：未显式给出 `-t`/`--module` 时由 `run`/`dry-run` 构建（标记的规则及其全部传递生产者；无标记则构建完整 DAG） |

```toml
[[rules]]
name = "critical_step"
priority = 10   # Runs ahead of lower-priority rules
target = true   # built by `run`/`dry-run` when no -t is given
```

### 可选与必需规则 {#optional-and-required-rules}

| 字段 | 类型 | 描述 |
|---|---|---|
| `optional` | Boolean 或 `"any"` | `true`：任一声明输入缺失时跳过（不报错）——字面 glob 仅无匹配时算缺失。`"any"`：至少一个声明输入存在时运行，全不存在才跳过——替代输入模式，如接受任一 mapper/aligner 所写文件的使用方。`false`（默认）：所有输入必须存在 |
| `required` | Boolean | `false` 时此规则失败不使运行失败：记录并列出失败，阻塞下游，运行退出 0（best-effort/continue-on-error，如 QC）。默认 `true`——必需失败使运行失败（或有 `--keep-going` 时继续运行但仍非零退出并列出失败：keep-going 改变调度，绝不改变判定） |

```toml
[[rules]]
name = "experimental"
optional = true     # Skip if input data is absent
required = false    # Failure is reported but does not fail the run

[[rules]]
name = "filter_bam"
# Run when any of the mapper-specific BAMs exists (bwa writes *_PE.mapped.bam,
# bwamem/bt2/circularmapper write {sample}.mapped.bam); skip only when none do.
optional = "any"
input = [
    "results/mapping/bwa/{sample}_PE.mapped.bam",
    "results/mapping/bwa/{sample}.mapped.bam",
    "results/mapping/bt2/{sample}.mapped.bam",
]
```

规则因所有可选输入不存在而跳过时，非可选下游也跳过（“blocked by skipped upstream dependency”），而不是在缺文件情况下执行注定失败的 shell。在本地执行器中，自身 `when` 条件在计划期判定为 false 的依赖不受此限：该门禁在阻塞依赖分类之前评估（与 `dry-run` 一致），因此该规则以 `condition evaluated to false` / `skip-when-condition` 跳过，既不被阻塞也不失败。在计划期延迟的运行时读取器门禁（对缺失或 pending 文件调用 `reads_count`/`wc_lines`/`file_size`/`regex_extract`/`json_value`）不会判定为 false，仍受阻塞分类约束。

计划期可选分类（`dry-run`、`validate --json`）会感知计划生产者（issue #1667）：如果某个可选输入在磁盘上存在**或**由拓扑计划顺序中更早、将运行或保留输出的规则所声明的输出覆盖（精确路径、glob 输入匹配、受保护 shell glob 声明或目录路径；已展开 `{config.*}`），则该输入可满足。普通 `output` 条目是字面文件路径：`data[1].txt` 或 `data?.txt` 的生产者绝不会声明 `data1.txt`。包含 glob 元字符的普通输入是 shell glob 模式：`input = ["data[1].txt"]` 匹配 `data1.txt`，而不是字面文件名 `data[1].txt`（要匹配字面文件请转义为 `data[[]1].txt`）。语法有效的普通 glob 形状输入不会被 validate/W020 标记为字面缺失路径；匹配与零匹配 glob 遵循与 dry-run/run 相同的 shell-glob 语义，而格式错误的普通 glob（`ref/[abc`、`ref/a**b`，或包含 `/` 的字符类如 `ref/[/]`/`ref/[a/b]`）会一致报告为缺失。`protected_output` 声明也是 DAG 生产者声明——包括 shell glob 形式如 `ref/*.secret`，它们可匹配具体/glob/目录使用方，通过模式重叠匹配重叠的目录过滤器与 glob 输入（`a*`、`ref/a*.secret`），并满足缺失源门禁——因此针对生产者受保护副作用排序的使用方总会得到真实依赖边，且无论规则名或 `priority` 如何，生产者都会先运行；扇出 `protected_output` 模板会使用与就绪度相同的逐实例绑定具体化。该计划期重叠是乐观模式可满足性，而非具体文件证明：声明 `ref/*.secret` 但只写入 `ref/a.secret` 的生产者，可能让重叠的 `b*` 使用方被计划为可运行，而 `run` 会检查实际文件并跳过它；不相交模式仍被拒绝。受保护模式和候选输出会像其他 glob 路径一样规范化 `./`、重复的 `/` 和 `/./`（因此 `./ref/*.secret` 在失败失效、回收和 GC 中保护 `ref/a.secret`），根点拼写如 `[.]` 在重叠包含中会像 `./` 一样规范化，解析为 `..` 的父级拼写会被拒绝，包含 `/` 的字符类会被像其他 glob 组件一样拒绝。只有磁盘上仍然存在的输出才计入保留/最新或新跳过规则；保留的 shell glob 声明会展开为其具体的现存文件，因此存活的同级文件绝不会证明已删除路径。除非记录的非 ancient 输入缺失（清单失效），否则保留/墓碑 `Skipped` 优先于可选缺失输入；`ancient` 输入绝不会使保留规则失效（issue #1668）。被结果为 false 的 `when`、零 scatter 扇出、墓碑删除或自身被可选跳过的生产者不满足使用方，而被跳过可选链阻塞的非可选规则不产出任何输出（#1624），因此由被阻塞规则供给的下游可选规则为 `SkippedOptional`，跳过可选链会传播；dry-run 将被阻塞的非可选规则报告为 `skip`（`skip-blocked-optional-dependency`）。执行器中可选输入门禁先于新鲜度运行，因此已有新鲜输出但可选输入缺失的可选规则仍为 `SkippedOptional` 而非 `skip-fresh`。带模式的 `input = { path = "...", pattern = "..." }` 目录输入（必需或可选）仅当目录包含匹配过滤器的条目（或计划输出匹配它）时才满足；匹配目录条目（包括空子目录）的过滤器算作存在，而没有匹配条目的目录在就绪度、dry-run、validate/W020 以及运行预检/执行器中一致视为缺失。过滤器会展开 `{config.*}`，支持 glob 字符类/范围（`[ab]`、`[0-9]`、`[!a]`）以及类似 `glob::glob` 的字面 `]`/`-` 边界情况，`**` 在文件系统遍历和生产者/重叠匹配器中均递归：`**` 组件匹配任意深度（包括零），因此结尾的 `/**` 既匹配直接文件也匹配嵌套文件，同时要求至少一个组件，以 `/` 结尾的模式匹配目录条目。递归模式会像 `glob::glob` 一样规范化 `./`、重复的 `/` 和 `/./`，字面前缀（包括方括号转义的字面组件如 `qc[[]1]`）会将遍历剪枝到其自身子树；会解析为 `..` 的方括号转义拼写（`[.][.]`、`[.].`、`.[.]`）不遍历父目录（只有原始的 `..` 组件才会）。目录输入的路径拼写会为声明路径和字面生产者输出规范化 `.`/`./`、重复的 `/` 和 `/./`；相对根目录输入只匹配严格位于其下的相对输出，空展开输入（例如 `{config.extra}` 默认为 `""`）不贡献边或缺失源要求。递归遍历会跟随符号链接目录并进行祖先链循环检测——不同别名各自枚举，同时循环会终止；字面根通过循环别名解析到词法祖先的模式（例如 `b/loop/**/*.txt` 且 `b/loop -> ..`）会被完全排除而不是遍历。它会带警告（按路径去重，范围为进程生命周期；每个 CLI 命令都是独立进程）跳过不可读的子子树以使可读匹配保留；不可读的字面根不产生任何匹配（快照/收集会报告根读取错误），而非递归模式保留 `glob::glob` 的 stat 语义，因此 `*/` 可以匹配递归 `**/` 跳过的不可读子目录。非递归模式中匹配到的不可读子目录会在清单收集时被跳过，而可读匹配仍会被记录。未过滤目录输入遵循快照分支语义：真实目录必须可列举，指向目录且可 stat 的符号链接按单个条目接受，在普通文件上声明的 `FilePatterns::Dir` 会被一致视为缺失/被跳过；可列举但不可遍历的目录（例如模式 `400`）仍视为存在，会带警告跳过无法 stat 的子项，并可能记录空清单或不完整清单（尽力而为的变更跟踪）。它排除悬空符号链接和非 UTF-8 名称，使它们绝不会被计为存在（包括未过滤的目录扫描（未过滤的 `FilePatterns::Dir` 清单也会跟踪不可读子项下的可读文件））；格式错误的过滤器如 `[abc`、`a**b`，或包含 `/` 的字符类（`ref/[/]`、`ref/[a/b]`）不匹配任何内容，并在 dry-run、validate、就绪度和 run 中一致不可解析。包含 glob 元字符的固定目录名（如 `qc[1]`）按字面匹配，包括没有 `pattern` 的 `FilePatterns::Dir`（其内容仍记录在输入清单中，缺失则为缺失源）。`validate --json` 会只读且静默地读取默认检查点以实现与 dry-run 的墓碑/保留输出一致性。因此对于具体计划生产者，干净树预览与 `run` 一致：若更早计划规则将写入某可选规则的输入，该可选规则会被计划运行，而不是 `skip-optional-inputs`。受保护 glob 重叠是已记录的例外——乐观模式重叠可能计划一个重叠的可选使用方，而 `run` 因其生产者的具体文件不匹配而跳过它。

没有必需规则依赖时，跳过的可选规则**不是**失败：运行成功并将该规则计为 skipped。但若**必需**（默认 `required = true`）非可选下游因可选上游缺输入跳过而被阻塞——直接或经由中间阻塞规则（包括标为 `required = false` 者）——运行失败，而不是在下游声明输出缺失时报告 `completed`。退出码非零，`--json` 报告 `status: "failed"`，每条阻塞必需规则在 `results.failed`（和 `results.blocked`）中，失败摘要同时指出阻塞规则、被跳过可选上游及跳过原因。`dry-run` 镜像此判定：计划不可运行，`blocked` 携带 `code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"` 条目，指出被阻塞的必需规则（`rule`）、直接跳过的上游依赖（`dependency`）、根层跳过的可选生产者（`optional_upstream`）、其 `missing` 输入、`message` 和 `suggestion`。可选依赖和 `required = false` 依赖不会使计划不可运行。阻塞规则在检查点中持久为 failed，使 `status` 和 `resume` 看到不完整状态；日后输入满足可选生产者后运行正常。要让下游保持 best-effort，可声明 `required = false`（阻塞被报告但退出 0——注意该 best-effort 规则下游的必需规则仍阻塞并失败）；让下游可选（或用 `when` 门禁，使规则先评估自身门禁——在本地执行器中，门禁在计划期判定为 false 的依赖在 `dry-run` 和 `run` 中都会在阻塞依赖分类之前被该门禁跳过；在计划期延迟的运行时读取器条件仍受阻塞检查约束，且 `run --profile` 会从提交中剪除计划期门禁关闭的规则）以评估自身输入或被修剪；给 `optional = "any"` 规则无条件 fallback 输入以仍生产输出；或仅在可选输出存在时消费它。

在**本地执行器**中，自身 `when` 条件在计划期判定为 false 的依赖会在阻塞依赖分类之前被该门禁跳过：`dry-run` 将其报告为 `skip / when condition false`（绝不会是 `BlockedOptionalDependency`），`run` 仅将其计入跳过（绝不会计入 `results.failed` 或 `results.blocked`），且它既不会使运行失败，也不会使计划不可运行——即使可选生产者上游被跳过或中间规则被阻塞。该优先级对必需、`required = false` 和可选依赖同样适用，并与本地执行器一致——门禁一旦判定，执行器会在可选输入和阻塞处理之前评估 `when`。在计划期延迟的运行时读取器条件（对缺失或 pending 文件调用 `reads_count`/`wc_lines`/`file_size`/`regex_extract`/`json_value`）届时不会判定为 false：预览和本地 `run` 在可选上游被跳过时仍将必需依赖归类为阻塞，因为阻塞分类先于执行器的运行时门禁。在 `run --profile` 集群路径上，计划期门禁关闭的规则会从提交中剪除并从集群结果计数中省略（不计为跳过），且驱动器的阻塞传播先于派发时运行时 `when` 门禁运行，因此失败上游下游的运行时 false 规则在那里可能被记录为阻塞。

此跳过可选输入、阻塞记账和必需失败判定是**本地执行器**契约：`run --profile`（集群驱动）不运行本地 `optional_inputs_missing` 门禁，集群作业遵循调度器自身状态语义。

### 日志与 Benchmark {#logging-and-benchmarking}

| Field | Type | Description |
|-------|------|-------------|
| `log` | String | 规则日志路径。引擎只在 shell 中展开 `{log}` 占位符（相对工作目录渲染；`scratch = true` 时为绝对路径）并创建父目录 — 填充文件是规则自身的职责，通常在 shell 中使用 `2> {log}`（stderr） |
| `benchmark` | String | 逐实例 benchmark 文件 — 规则完成后引擎将采样指标以 JSON 写入此处 |

```toml
[[rules]]
name = "align"
log = "logs/align_{sample}.log"
benchmark = "benchmarks/align_{sample}.json"  # per-instance JSON, written by the engine
shell = "bwa mem ... 2> {log}"
```

### 作业分组与缓存 {#job-grouping-and-caching}

| Field | Type | Description |
|-------|------|-------------|
| `group` | String | 保留元数据：集群数组按设计以规则模板名分组；该标签会为外部工具往返保留 |
| `cache_key` | String | 内容寻址输出复用：当键、输入、输出和渲染命令的哈希与上次运行完全相同时恢复缓存输出 |

```toml
[[rules]]
name = "variant_call"
group = "variant_calling"       # reserved metadata (grouping keys on the template name)
cache_key = "vc_v2.0"           # Content cache key — outputs are reused when content is identical
```

### 动态输入解析 {#dynamic-input-resolution}

| Field | Type | Description |
|-------|------|-------------|
| `input_function` | String | 纳入规则指纹但**尚未调用** — 当前不执行动态输入解析，`lint` 以 `W036` 标记每次使用（动态输入请使用 `expand_inputs` 或 `output_pattern`） |

### 任意元数据 {#arbitrary-metadata}

| Field | Type | Description |
|-------|------|-------------|
| `rule_metadata` | Table | 领域特定元数据（检测类型、物种、实验方案等）— 供外部工具往返使用的表面；引擎本身不渲染它 |

```toml
[[rules]]
name = "wgs_align"
[rules.rule_metadata]
assay = "WGS"
organism = "Homo sapiens"
protocol = "Illumina_NovaSeq_6000"
```

### Scatter-Gather（旧版） {#scatter-gather-legacy}

`scatter` 字段提供对变量的 fan-out 并行及可选 gather。新工作流优先使用统一的 [`transform`](#transform-unified-scatter-gather-operator) 算子。

| Field | Type | Description |
|-------|------|-------------|
| `scatter.variable` | String | 扇出所用变量（如 `"chr"`） |
| `scatter.values` | Array | 扇出值列表 |
| `scatter.values_from` | String | 提供值的配置变量引用 |
| `scatter.gather` | String | gather 规则名称 |

```toml
[[rules]]
name = "per_chr"
scatter = { variable = "chr", values = ["chr1", "chr2", "chr3"] }
```

scatter 对**零值**fan-out 的规则（声明 `values = []`、无 `values_from`，或 `values_from` 引用解析为空列表的配置键）产生零实例且永远不能运行。这是硬 **E023** 验证错误，指出规则和变量；`run`/`dry-run` 在展开时以相同文本失败。空 `scatter.variable` 同样是 E023：没有绑定名，实例只能携带字面占位符。对空 scatter 规则，validate 仍跳过输入存在性检查（E010/W020）和 W033 输出冲突 lint，因为不能运行的规则不应增加永远不会读取的输入噪声——但退化声明本身绝不静默接受。

**无法解析**的 `values_from`（缺失配置键、非字符串/数组值）被有意不视为静态空值：CLI `--arg` 覆盖或父 `[[include]]` 仍可能提供键，因此 validate 保留输入存在性检查以暴露拼写错误，而键仍缺失时 `run`/`dry-run` 拒绝计划。更严格的 `[[values]]` 表在解析时拒绝空或不可解析引用。

退化 scatter/transform 域失败关闭——绝不会产生报告成功却不执行任何内容的计划：

| 退化输入 | `validate` | `run` / `dry-run` |
|---|---|---|
| `[rules.scatter]` `values = []`（无 `values_from`） | E023 | 非零，指出规则+变量 |
| `[rules.scatter]` `values_from` 解析为空列表 | E023 | 非零，指出规则+变量 |
| `[rules.scatter]` `values_from` 不可解析（缺键） | 仅输入存在性检查 | 非零，指出规则+变量 |
| `[rules.scatter]` `variable = ""` | E023 | 非零，指出规则 |
| `[[sample_groups]]` 条目 `samples = []` | W042 警告（队列可由 `--samples` 提供） | 无运行时样本且规则使用 `{sample}`/`{group}` 时非零 |
| `[[values]]` 为 `values = []` / 空 `values_from` | 解析期错误 | 解析期错误 |
| `sample_pattern` / `pairs_pattern` 零文件匹配 | 通过（数据可能未挂载） | 规则使用 `{sample}`/`{group}` 或 pair 占位符（`{pair_id}`、`{experiment}`、`{control}` 等）时非零 |
| `transform.split.n` = `0` | E023 | 非零 |
| `transform.split.n` 为负 | E023 | 非零 |
| `transform.split.n` 非整数 | E023 | 非零 |
| `transform.split.n` 超过 100,000 实例上限 | E023 | 非零（绝不物化实例） |
| `transform.split.by` 为空或缺失 | E023 | 非零，指出规则 |
| `transform.split` 无 `values`/`values_from`/`n`/`glob` | E023 | 非零 |
| `transform.split.glob` 零文件匹配 | 通过（数据可能未挂载） | 非零 |

split 数量上限复用引擎全局 `MAX_COMBINATIONS`（`100_000`），通配符和 `[[values]]` fan-out 已执行此上限：天真的 `0..n` 展开会耗尽内存，而不是产生可用计划。

### 展开输入 {#expand-inputs}

`expand_inputs` 字段通过笛卡尔积展开生成额外输入组合。

| Field | Type | Description |
|-------|------|-------------|
| `expand_inputs[].pattern` | String | 带变量的输入模式 |
| `expand_inputs[].variables` | Table | 变量名 → 配置引用（TOML 数组或逗号分隔字符串） |

```toml
[[rules]]
name = "multi_ref_align"
expand_inputs = [
  { pattern = "refs/{ref_genome}.fa", variables = { ref_genome = "config.ref_genomes" } }
]
```

变量也可引用 `[config]` 节 — 使用 TOML 数组或字符串：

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
```

**配置引用语义：**

| 配置值 | 展开为 |
|---|---|
| `["a", "b"]`（数组） | `a`、`b` |
| `"a"`（无逗号字符串） | `a` |
| `"a,b,c"`（逗号连接字符串） | `a`、`b`、`c`（按逗号拆分并 trim） |
| `["a,b"]`（单元素数组） | `a,b` 作为单值——含逗号字符串的逃生舱 |

内联字面量（直接写在 `variables` 中的普通字符串，如 `sample = "S1,S2"`）始终作为单值，绝不拆分——逗号拆分只适用于 `config.*` 引用。

引擎用逗号连接字符串注入合并样本列表（`config.samples_list`、`config.samples_<group_name>`——见 [合并多个样本来源](#merging-multiple-sample-sources)），因此可直接引用。

**聚合惯用法**——多样本 merge/collapse 步骤通过 `{input}` 消费展开输入，渲染为空格连接：

```toml
[[rules]]
name = "merge_bams"
expand_inputs = [
  { pattern = "aln/{sample}.bam", variables = { sample = "config.samples_list" } }
]
output = ["merged.bam"]
shell = "samtools merge {output[0]} {input}"   # aln/S1.bam aln/S2.bam ...
```

同一列表的 shell 循环行为相同（`for f in {input}; do ...; done`——社区目录中 MultiQC 聚合规则使用的模式）。注意有意区分：`config.samples_list` 在展开 fan-out 时是**逗号连接**，而 `{input}` 在 shell 消费时是**空格连接**。不要直接对 `{config.samples_list}` 做 shell 循环——逗号连接值会作为单个词迭代；仅在展开形式确实不可用时用 `tr ',' ' '`。chunk 级聚合使用 transform 算子的 `combine` 阶段（见 [Transform Operator](../gallery/transform-operator.md)）。

**与 `[[values]]` 表的命名空间冲突**——expand_inputs 模式中匹配 `[[values]]` 表名的裸 `{name}` 被视为该表：规则按每个表项 fan-out，逐项展开模式（`values = ["chr1", …, "chrM"]` 的 `{chr}` 表示 24 个独立实例，而不是“一次全部染色体”）。因此，为*字面*含义（“收集所有 chr 的 calls”）复用表名的聚合规则会静默产生逐项 scatter，其实例通常共享输出路径并竞态——修复是为聚合读取使用不同变量名，或为真正逐项规则按表通配符键控输出：

```toml
# Full example — namespace-collision with [[values]] tables (copy-paste runnable)
[workflow]
name = "chr-collision-demo"
version = "1.0.0"

[config]
chrom_list = ["chr1", "chr2", "chr3"]   # the aggregation binding's source

[[values]]
name = "chr"
values = ["chr1", "chr2", "chr3"]

# WRONG: 'chr' is the [[values]] table — the rule fans into 3 instances
# per pair, every one writing the SAME vcf.raw/{pair_id}.vcf.gz and racing
[[rules]]
name = "merge_chr_vcfs_bad"
expand_inputs = [{ pattern = "vcf.call/{chr}/{pair_id}.vcf.gz" }]
output = ["vcf.raw/{pair_id}.vcf.gz"]
shell = "bcftools concat {input} > {output[0]}"

# RIGHT (aggregation): bind the dimension through `variables` instead —
# the pattern expands to ALL entries inside ONE instance ({input} is the
# space-joined list), so the merge happens once
[[rules]]
name = "merge_chr_vcfs"
expand_inputs = [
  { pattern = "vcf.call/{chrom}/{pair_id}.vcf.gz",
    variables = { chrom = "config.chrom_list" } }
]
output = ["vcf.raw/{pair_id}.vcf.gz"]
shell = "bcftools concat {input} > {output[0]}"

# RIGHT (scatter): keep the bare table wildcard, but key the outputs by it
[[rules]]
name = "call_chr"
output = ["vcf.call/{chr}/{pair_id}.vcf.gz"]
shell = "bcftools call -v -o {output[0]}"

[[pairs]]
pair_id = "P1"
experiment = "P1_T"
control = "P1_N"

[[pairs]]
pair_id = "P2"
experiment = "P2_T"
control = "P2_N"
```

两个“RIGHT”形式的基数不同：`variables` 绑定聚合产生一个实例，其 `{input}` 列出所有染色体；裸通配符 scatter 每染色体一个实例（通常再对键控输出做下游聚合）。
预检将竞态形状报告为 `SCI-AGG-RACE`，指出未键控 fan-out 维度（见 [`oxo-flow dry-run` → Scientific Preflight](../commands/dry-run.md#scientific-preflight)）。
检查是静态的，因此 [`oxo-flow validate`](../commands/validate.md#aggregation-race-sci-agg-race-surfaced-in-validate) 也以警告报告同一代码——竞态形状在任何展开或执行前已知。

---

## 通配符 {#wildcards}

通配符支持动态、基于模式的流水线定义。有关发现、展开和约束通配符的详细说明，请参阅[通配符参考](./wildcards.md)。

### 基本语法 {#basic-syntax}

在文件路径中使用 `{name}` 进行动态展开：

```toml
input = ["raw/{sample}.fastq.gz"]
output = ["aligned/{sample}.bam"]
```

### 内置占位符 {#built-in-placeholders}

内置占位符使用相同语法，但具有保留含义：

| 占位符 | 展开为 |
|---|---|
| `{input}` | 所有输入文件组成的空格分隔列表 |
| `{input[N]}` | 第 N 个输入文件（从 0 开始编号） |
| `{input.name}` | 规则 `input` 映射中 `name` 项的值（`input = { name = "..." }` → `{input.name}`）；任意键均可，例如 `input = { reads = "..." }` → `{input.reads}` |
| `{output}` | 所有输出文件组成的空格分隔列表 |
| `{output[N]}` | 第 N 个输出文件（从 0 开始编号） |
| `{output.name}` | 规则 `output` 映射中 `name` 项的值（`output = { name = "..." }` → `{output.name}`）；任意键均可，例如 `output = { bam = "..." }` → `{output.bam}` |
| `{threads}` | 分配给此规则的线程数 |
| `{memory}` | 分配给此规则的内存 |
| `{effective_threads}` | 将声明线程数限制到机器 CPU 数后、实际提供给工具的并发数。当声明值代表 HPC 规模标签时，应在 `--threads`/`-t` 等参数中使用它（例如规则声明 `threads = 12`，在 4 核机器上渲染为 `4`）。未设置时渲染为 `1` |
| `{effective_memory_mb}` | 将声明内存限制到机器总内存后、实际提供给工具的堆预算，单位为整数 MB。在 JVM 参数（`-Xmx{effective_memory_mb}m`、`-Xms…`）中使用它，使工具按机器规格调整自身，而不是因硬编码 HPC 值（如 `-Xmx29491M`）而 OOM。未设置时渲染为机器全部内存 |
| `{log}` | 规则 `log` 字段的路径（每个实例通配符 `{sample}`、`{pair_id}`、`{assembler}` 等以及 `{config.x}` 均按实例展开；本地和集群后端都会自动创建父目录） |
| `{config.*}` | `[config]` 节中的值（普通值、声明的默认值或 CLI 覆盖值） |
| `{meta.<column>}` | 当实例集按 `metadata_file` / `[metadata]` 列分组时绑定的每样本元数据列（参见[样本元数据](#sample-metadata-metadata_file)和[按元数据列分组](#grouping-by-metadata-column)），可在任意规则的 `input`、`output`、`shell` 或 `when` 中使用 |
| `{wildcard.*}` | 按与 `when` 条件相同的语法进行逐实例绑定，包括样本组 `metadata` 键（如 `{wildcard.umi1_pattern}`）和展开键。未绑定的键保留字面花括号标记 |

**为何提供有效值配对** — `{threads}`/`{memory}` 渲染的是*声明*值，以保持资源池语义（超出池容量的规则会预留整个池并独占运行）。`{effective_*}` 配对渲染的是工具在本机上*实际*能获得的值。嵌入资源规格参数的规则应使用有效值配对；只传递资源池声明的规则可以继续使用普通配对。

**Shell 的 `${...}` 不是占位符语法**。Bash 参数展开 — 如 `${#parts[@]}`、`${ch##*.clones_}`、`${config[x]}` — 永远不会被当作引擎占位符：验证会跳过该组，逐实例扇出展开和执行器渲染也都保持原样。因此，与扇出标记同名的 shell 变量会保持不变（`echo ${threads}` 执行 `${threads}`，而非 `${4}`），shell 默认值也保留花括号（即使 `{sample}` 已绑定，`${q:-{sample}}` 仍按原样传给 shell）。只有上表单花括号 `{token}` 形式（以及扇出词汇 `{sample}`、`{group}`、`{pair_id}`、`{experiment}`、`{control}`、`{tumor}`、`{normal}`、`{chunks}`）才是占位符。花括号组（`{ echo hi; }`）、花括号展开（`{1..10}`、`{a,b}`）和 awk 主体（`{print $1}`）均保持为 shell 文本。每条执行规则渲染后的命令都会扫描残留占位符；参见[占位符验证](../commands/run.md#placeholder-validation-strict-by-default)。

**容器内存遵循相同策略** — docker/singularity 规则将声明内存作为 `--memory` cgroup 限制，并按相同方式钳制到机器总内存（例如在 4G 机器上声明 `memory = "72G"` 的规则以 `--memory 4G` 运行，而非设置内核永远无法支撑的限制）。因此，支持 cgroup 的工具（picard、STAR、Cell Ranger）在各种机器规格下都能看到真实限制。

**上限包含 swap** — 上述机器总内存为 RAM + swap（swap 是内核在压力下使用的后备内存；忽略它会浪费小型机器上的真实容量）。当延迟比余量更重要时，传入 `--max-memory` 将上限固定为仅 RAM。

**设置前先验证现有环境** — 当环境缓存为空（例如 `--rerun` 清除了检查点），但 conda 环境已存在时，oxo-flow 会就地验证并将其标记为就绪，而不是重新运行设置流程，因为后者的 `conda env update` 回退会通过网络重新求解全部依赖。

**环境创建按环境串行化，而非按机器串行化** — 并发进程创建*同一个*环境会破坏彼此的事务，因此设置流程持有以环境缓存键为键的排他锁（`~/.oxo-flow/locks/env-<sha256>.lock`）；根据 conda/pixi 语义，*不同*环境彼此独立，不会争用。等待有上限（默认 2 小时，可通过 `OXO_ENV_LOCK_TIMEOUT_SECS` 调整）：等待者每 60 秒记录一次日志，超时会在诊断中给出锁路径并使规则失败，而非挂起整个运行。锁文件写入持有者 PID 以便诊断。在共享账户中，一个用户缓慢的求解只会阻塞同一环境的创建者。

**进程启动看门狗** — 规则原则上可能停留在 *Running* 状态却始终未创建子进程（调度器唤醒丢失、环境仍在设置，或正在等待资源池）。引擎每 30 秒将其认为正在运行的规则与实际可见进程进行比较；若规则已 Running 超过 `OXO_FLOW_SPAWN_WATCHDOG_SECS`（默认 600）且完全没有子进程，则按名称报告，并区分两种情况。若规则正在资源池排队 — 尚未获得线程/内存 — 报告为 WARN，并指向调度器自身的 60 秒阻塞行，因为排队等待是良性的，会自行解除。若规则*未*排队（已获得资源，或停留在环境设置中）且仍无子进程，则生成 `tracing::error!` 报告 — 这是真正的唤醒丢失特征 — 在未达到重新排队阈值的触发中明确给出调度状态 `dispatched-not-forked`，在升级触发时给出 `state = "requeued"`。两类报告均写入运行日志和 stderr。看门狗会重新计时：规则超过阈值后每 30 秒重新报告一次，并携带每规则触发次数（看到存活子进程或规则重新排队时重置）。只有既未排队也无子进程的时间才计入重新排队：排队 WARN 使用独立计数，在池中等待会重置空闲计时和 ERROR 计数，因此结束长时间排队的规则仍有完整的阈值时间来启动子进程。在 ERROR 计数达到 `OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES`（默认 6，按默认值约为 13 分钟：首次在 600 秒阈值触发，之后每 30 秒触发）的未排队 tick，卡住规则会重新排入 *Pending*，而非永久堵塞其通道：引擎杀死卡住的进程树，中止从未 fork 的启动任务，释放其持有的池预留，清除检查点运行集合条目，并在规则下次就绪时重新调度。若再次卡住，引擎会持续重新排队 — 每次重新排队都会重置触发计数，因此永久卡住的规则会在 Running 与 Pending 间循环，而非使运行失败；目前没有累计重新排队上限。若重新排队本身找不到规则的启动任务，运行会以内部错误明确失败，而非静默缩减提交上限。两个看门狗参数均调节本地执行，本地 web 启动白名单会转发二者，因此由 web 启动的 CLI 运行使用与直接 CLI 运行相同的阈值和重新排队触发次数。

**数组型 `{config.*}`** — 值为数组的 `[config]` 键在 shell 中渲染为以空格连接的列表（`["a", "b"]` → `a b`），与 `{input}` 约定一致；可用 `for x in {config.tools}` 迭代。

**`{input}` 与 `{input[N]}`** — 数组只有一个元素时两者等价（`{input}` 以空格连接全部输入，`{input[0]}` 取第一个）。实用建议：

- **单个输入/输出**：两种形式均可 — `{input}` 和 `{output}` 最简单
- **多个输入/输出**：使用 `{input[0]}`、`{input[1]}` 等选择特定文件，或使用 `{input}` 一次传递全部文件
- 带下标的形式明确表达*意图*（“此规则恰好期望这个文件”），因此在多步骤流水线中，即使数组只有一个元素也仍有价值

等于或超出声明数量的下标永远不会被替换：渲染会在命令中保留字面 `{input[N]}`，工具随后以无关的“No such file”错误失败。`oxo-flow lint` 以 **W034** 静态捕获此问题（它还会标记因声明编辑导致排序键下标变化的映射形式规则 — 下标位置对应排序后的键，而非文本顺序）。

### 命名输入与输出 {#named-input-output}

对于包含许多文件的复杂规则，可为 `input`/`output` 字段提供内联映射（`FilePatterns::Map`），并通过 `{input.<name>}` / `{output.<name>}` 引用各项：

```toml
[[rules]]
name = "align"
input = { reads1 = "raw/{sample}_R1.fastq.gz", reads2 = "raw/{sample}_R2.fastq.gz" }
output = { bam = "aligned/{sample}.bam" }
shell = "bwa mem {input.reads1} {input.reads2} > {output.bam}"
```

不存在 `[rules.named_input]` / `[rules.named_output]` TOML 表 — 映射本身就是 `input`/`output` 的值（名为 `named_input` 的子表会触发 [E017](./glossary.md#diagnostic-codes) 验证错误）。

引用规则未声明的键时同样不会替换（渲染时保留字面花括号文本），并会与规则实际键一起被 **W034** 标记，因此 `{input.tumer}` 等拼写错误会在 lint 阶段报告，而不是最终表现为工具失败。

### 目录输入 {#directory-input}

当规则消费目录下的所有文件时，应使用 `{ path = ..., pattern = ... }` 形式显式声明，而非裸字符串：

```toml
[[rules]]
name = "analyze"
input = { path = "results", pattern = "*.bam" }
shell = "multiqc {input.path}"
```

`pattern` 可选（省略时跟踪整个目录）。显式形式始终连接到所有向该目录写入的生产者 — 可选地按 glob 过滤 — 而裸字符串输入采用目录与文件的启发式判断（末尾 `/`、末尾 `/.`，或末组件没有已知扩展名 — 未知扩展名被视为保守的目录候选 — 时视为目录）。启发式无法知道 `results.txt` 指的是名为 `results.txt` 的*目录*；当目录合法地使用类似文件的名称时，请使用上述显式形式或 `depends_on`。目录输入遵循快照分支语义：真实目录必须可列举，指向目录且可 stat 的符号链接按单个条目接受，在普通文件上声明的 `FilePatterns::Dir` 会在 validate/W020、dry-run、就绪度、SourceView 和 run 中一致视为缺失/被跳过。可列举但不可遍历的目录（例如模式 `400`）仍视为存在，会带警告跳过无法 stat 的子项，并可能记录空清单或不完整清单。

声明的 `pattern` 限制什么算作存在的目录输入：仅当目录存在且包含至少一个匹配该过滤器的条目（或上游计划输出匹配该过滤器）时才满足。匹配目录条目（包括空子目录）的过滤器算作存在；没有匹配条目的目录对必需规则和可选规则同样视为缺失，覆盖就绪度、dry-run、validate/W020 以及运行预检/执行器。过滤器会展开 `{config.*}`，支持 glob 字符类/范围（`[ab]`、`[0-9]`、`[!a]`），且 `**` 在文件系统遍历和生产者/重叠匹配器中均递归：`**` 路径组件匹配任意深度（包括零），因此结尾的 `/**` 匹配直接文件与嵌套文件，同时要求至少一个组件，裸 `**` 匹配任意深度的文件/目录；以 `/` 结尾的模式匹配目录条目（`**/`、`sub/**/`、`**/sub/`、`**/*.secret/`）。递归模式会像 `glob::glob` 一样规范化 `./`、重复的 `/` 和 `/./`，字面前缀（包括方括号转义的字面组件如 `qc[[]1]`）会将遍历剪枝到其自身子树；会解析为 `..` 的方括号转义拼写（`[.][.]`、`[.].`、`.[.]`）不遍历父目录（只有原始的 `..` 组件才会）。目录输入的路径拼写会为声明路径和字面生产者输出规范化 `.`/`./`、重复的 `/` 和 `/./`；相对根目录输入只匹配严格位于其下的相对输出，空展开输入（例如 `{config.extra}` 默认为 `""`）不贡献边或缺失源要求（字面为空的已声明 `FilePatterns::Dir` 路径会被验证拒绝）。递归遍历会跟随符号链接目录并使用基于祖先链的规范路径循环检测——不同别名各自枚举，同时循环会终止；字面根通过循环别名解析到词法祖先的模式（例如 `b/loop/**/*.txt` 且 `b/loop -> ..`）会被完全排除而不是遍历。它会带警告跳过不可读的子子树以使可读匹配保留；不可读的字面根不产生任何匹配（快照/收集会报告根读取错误），而非递归模式保留 `glob::glob` 的 stat 语义，因此 `*/` 可以匹配递归 `**/` 跳过的不可读子目录。它还会排除目标无法 stat 的条目（悬空符号链接）和非 UTF-8 名称，包括在未过滤的目录扫描中，使它们绝不会被计为存在；错误过滤器如 `[abc`、`a**b`，或包含 `/` 的字符类（`ref/[/]`、`ref/[a/b]`）不匹配任何内容。固定目录路径本身按字面匹配（名为 `qc[1]` 的目录不是字符类）。

### 自定义通配符 {#custom-wildcards}

任何不匹配内置占位符的 `{name}` 模式均视为通配符。oxo-flow 基于以下来源展开：

1. **文件发现**：扫描 `input` 路径中的匹配文件。
2. **显式列表**：在 [`[[pairs]]`](#pairs-experiment-control-pairing) 或 [`[[sample_groups]]`](#sample_groups-multi-sample-cohorts) 中定义。
3. **参数列表**：在 [`[[values]]`](#values-parameter-fan-out) 中定义。

## `[[values]]` — 参数扇出 {#values-parameter-fan-out}

`[[values]]` 声明参数列表，以与样本组相同的方式扇出规则 — 相当于上游的“对每个 assembler × binner”构造，但无需为每种组合硬编码一条规则：

```toml
[[values]]
name = "assembler"
values = ["spades", "megahit"]

[[rules]]
name = "assemble"
input = ["reads/{sample}.fq"]
output = ["assemblies/{assembler}/{sample}/contigs.fa"]
shell = "{assembler} -o {output} {input}"
```

- 每条引用 `{assembler}`（裸形式）或 `{values.assembler}`（命名空间形式）的规则都会按每个值展开为一个实例。引用可出现在任意触发字段 — 输入、输出、shell、`when`、`expand_inputs` 模式，**或规则的 `output_pattern`**：仅在模式中引用时，生产者也按每个值扇出，并将模式固化到每个实例，与 `{sample}`/配对通配符的现有行为一致。

  ```toml
  [[rules]]
  name = "assemble"
  output_pattern = "results/{assembler}/chunks.txt"   # fans out per value
  shell = "scripts/build_all.sh"
  ```
- `values_from = "config.x"` 在展开时从配置键解析值列表 — 逗号分隔字符串（`"u1,u2"`）或数组，与 `expand_inputs` 配置引用语义相同。随后可通过 CLI `--arg x=u1,u2` 或 profile 驱动扇出，无需编辑工作流；两者均设置时优先于静态 `values`。

!!! note "配置键必须在验证时存在"
    验证先于 CLI 覆盖应用，因此引用的键必须声明在工作流的 `[config]` 中（数组或逗号分隔字符串）— 可以先声明空默认值，再在命令行替换。若键不存在，验证会在考虑任何 `--arg` 之前失败：
    `[[values]] table 'x' has no values: values_from 'config.x' resolved
    to no values`，之后才会考虑任何 `--arg`。

- 多个 `[[values]]` 表彼此以及与样本组/配对之间形成笛卡尔积（顺序确定：第一个表变化最慢）。
- 实例名称沿用现有约定：
  `assemble_assembler_spades_batch_S1`.
- 值组名称必须唯一，且不得与保留通配符（`sample`、`pair_id`、`experiment`、`control`、`group`、`tumor`、`normal`、`experiment_type`、`tumor_type`）或执行器占位符（`input`、`output`、`log`、`threads`、`memory`）冲突 — 名为 `input` 的表会替换每条规则 shell 中的占位符。

---

## `[[pairs]]` — 实验-对照配对 {#pairs-experiment-control-pairing}

`[[pairs]]` 定义用于体细胞变异检测和其他比较分析的实验-对照样本对。

```toml
[[pairs]]
pair_id = "CASE_001"
experiment = "EXP_01"
control    = "CTRL_01"

[[pairs]]
pair_id = "CASE_002"
experiment = "EXP_02"
control    = "CTRL_02"
```

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `pair_id` | String | **是** | 此配对的唯一标识符 |
| `experiment` | String | **是** | 实验样本名称（别名：`tumor`） |
| `control` | String | 否 | 匹配对照样本名称（别名：`normal`） |
| `experiment_type` | String | 否 | 可选的队列标签（别名：`tumor_type`） |
| `metadata` | Table | 否 | 任意键值对（每个键成为一个通配符） |
| `when` | String | 否 | 在计划时求值的配对级门控：求值为 `false` 时，该配对声明**零个**规则实例。使用与规则 `when` 相同的条件词汇（`config.<key>` 真值/比较、`&&`/`\|\|`/`!`、括号、`file_exists(...)`）。引用没有匹配 `[config]` 键的 `config.<key>` 时求值为 `false`（未绑定→false 原则）— 计划时警告会指出该键，避免拼写错误静默丢弃整组配对规则 |

任何在 `input`、`output` 或 `shell` 字段中引用 `{experiment}`、`{control}` 或 `{pair_id}` 的规则，都会**自动展开**为每个配对对应的一个具体规则实例。未引用任何配对通配符的规则保持原样。

**展开后的规则命名：**`{rule_name}_{pair_id}`（例如 `mutect2_CASE_001`）。

### 使用 `when` 进行配对级门控 {#pair-level-gating-with-when}

一个静态 `[[pairs]]` 表可承载由 profile 切换的样本集 — `[config]` 中的开关决定哪些配对扇出：

```toml
[config]
extended = false   # flip via --profile or CLI override

[[pairs]]
pair_id = "EXTRA_001"
experiment = "EXP_02"
control = "CTRL_02"
when = "config.extended"
```

当 `extended` 为 `false` 时，`EXTRA_001` 不扇出任何规则；翻转开关并重新运行即可恢复该配对的实例（从保留的模板重新展开，即检查点重入模式）。未知键求值为 `false`，因此拼写错误的键（`when = "config.extened"`）会门控掉配对，并由计划时警告指出该键。

### 从外部文件加载配对 {#loading-pairs-from-external-file}

对于包含数百或数千配对的大型队列研究，请在 `[workflow]` 中使用 `pairs_file`：

```toml
[workflow]
name = "somatic-calling"
pairs_file = "metadata/pairs.tsv"  # or .csv, .json
```

**TSV 格式**（制表符分隔，必须有表头）：

```text
pair_id    experiment    control    experiment_type
CASE_001   EXP_01        CTRL_01    lung_adenocarcinoma
CASE_002   EXP_02        CTRL_02    colorectal
CASE_003   EXP_03        CTRL_03    breast_cancer
```

**CSV 格式**（逗号分隔）：

```text
pair_id,experiment,control,experiment_type
CASE_001,EXP_01,CTRL_01,lung_adenocarcinoma
CASE_002,EXP_02,CTRL_02,colorectal
```

**JSON 格式**：

```json
[
  {"pair_id": "CASE_001", "experiment": "EXP_01", "control": "CTRL_01"},
  {"pair_id": "CASE_002", "experiment": "EXP_02", "control": "CTRL_02"}
]
```

内联 `[[pairs]]` 与 `pairs_file` 可同时使用；两个来源的条目会合并。每个 `pair_id` 仍必须恰好来自一个来源：若同一 `pair_id` 在两处声明且内容相同，则去重并给出警告；若实验/对照内容不同，则构成配置错误，并指出两处声明（两份副本会以相同的 `{rule}_{pair_id}` 名称扇出规则）。同一规则适用于 `[[sample_groups]]` 与 `sample_groups_file` 之间重复的样本组名称。

### 从文件模式自动发现 {#auto-discovery-from-file-pattern}

对于已有配对文件的工作流，可在 `[workflow]` 中使用 `pairs_pattern`，通过扫描文件系统自动发现配对：

```toml
[workflow]
name = "somatic-calling"
pairs_pattern = "aligned/{pair_id}/{experiment}_vs_{control}.bam"
```

oxo-flow 扫描匹配此模式的文件，并从路径提取通配符。例如文件：

```text
aligned/CASE_001/EXP_01_vs_CTRL_01.bam
```

创建配对：

- `pair_id = CASE_001`
- `experiment = EXP_01`
- `control = CTRL_01`

**模式要求：**

- 必须包含 `{pair_id}`、`{experiment}` 和 `{control}` 通配符
- 可选 `{experiment_type}` 通配符也会被提取
- 模式转换为 glob（`*`）用于文件系统扫描

使用预先组织好的目录结构时，这消除了手动维护配对列表或外部文件的需要。

### 示例 {#example}

```toml
[[pairs]]
pair_id = "CASE_001"
experiment = "EXP_01"
control    = "CTRL_01"

[[rules]]
name   = "mutect2"
input  = ["aligned/{experiment}.bam", "aligned/{control}.bam"]
output = ["variants/{pair_id}.vcf.gz"]
shell  = "gatk Mutect2 -I {input[0]} -I {input[1]} -normal {control} -O {output[0]}"
```

生成具有具体文件路径的规则 `mutect2_CASE_001`。

完整临床体细胞检测流水线请见 [`examples/gallery/15_paired_experiment_control_pairs.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/15_paired_experiment_control_pairs.oxoflow)。

---

## `[[sample_groups]]` — 多样本队列 {#sample_groups-multi-sample-cohorts}

`[[sample_groups]]` 将样本组织为命名组（例如病例 vs. 对照），用于队列研究。

```toml
[[sample_groups]]
name    = "control"
samples = ["CTRL_001", "CTRL_002", "CTRL_003"]

[[sample_groups]]
name    = "case"
samples = ["CASE_001", "CASE_002"]
```

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `name` | String | **是** | 组名。名称 `auto-discovered` 被**保留** — 见下文 |
| `samples` | String 数组 | **是** | 此组中的样本标识符 |
| `metadata` | Table | 否 | 任意组级元数据；每个键均可在路径、shell 和 `when` 条件中作为通配符使用（`wildcard.<key>`） |

**保留组名：**`auto-discovered` 不得用于任何用户声明（内联 `[[sample_groups]]`、`sample_groups_file` 表，或 CLI `@`/`+@` 样本表）— 引擎在内部将其用于 [`sample_pattern`](#auto-discovery-with-sample_pattern) 发现结果；同名用户组会在重复所有权分析和实例命名（`{rule}_{group}_{sample}`）中无法区分。声明它属于配置错误；请重命名该组。

任何引用 `{sample}` 或 `{group}` 的规则，都会跨所有组按每个 `(group, sample)` 对展开一次。

**展开后的规则命名：**`{rule_name}_{group}_{sample}`（例如 `align_control_CTRL_001`）。

从 TSV/CSV 表加载组时，额外列会自动成为元数据键 — 参见[表列作为组元数据](#sheet-columns-as-group-metadata)。

### 从外部文件加载组 {#loading-groups-from-external-file}

对于大型队列，请在 `[workflow]` 中使用 `sample_groups_file`：

```toml
[workflow]
name = "cohort-analysis"
sample_groups_file = "metadata/groups.tsv"  # or .csv, .json
```

**TSV 格式**（样本可在字段内以逗号分隔）：

```text
name	samples	reads_layout	long_reads
short	CTRL_001,CTRL_002	pe
long	LR_001	ont	reads/flowcell1.fq.gz;reads/flowcell2.fq.gz
```

每行必须为每列提供值（制表符分隔，每行一条记录）— 缺少末尾单元格的行会使表解析失败并报长度不等错误。只有当该组的样本没有 `when` 门控或占位符引用某元数据键时，才可将单元格留空（空单元格表现为未绑定键，会在*两个*方向关闭门控 — 包括 `!=`）。

**JSON 格式**：

```json
[
  {"name": "control", "samples": ["CTRL_001", "CTRL_002"]},
  {"name": "case", "samples": ["CASE_001", "CASE_002"]}
]
```

与配对相同，在 `[[sample_groups]]` 和 `sample_groups_file` 中均声明的组名，内容相同时去重并给出警告，样本不同时则拒绝并报配置错误 — 参见[从外部文件加载配对](#loading-pairs-from-external-file)中的合并规则。

### 表列作为组元数据 {#sheet-columns-as-group-metadata}

在 TSV/CSV 表中，**除 `name` 和 `samples` 外的每一列都成为组元数据**：它按每个 `(group, sample)` 对扇出，在路径/shell/日志中表现为裸 `{key}` 通配符，在 `when` 条件中表现为 `wildcard.<key>` — 与内联 `metadata` 表使用相同词汇。队列可借此声明第二个读长维度：

```toml
[[rules]]
name   = "assemble"
input  = ["{long_reads}"]
output = ["asm/{group}_{sample}/assembly.fa"]
when   = "wildcard.reads_layout == 'ont' || wildcard.reads_layout == 'pacbio'"
shell  = "flye --nano-raw {input} --out-dir {output[0]}"

[[rules]]
name   = "qc"
input  = ["raw/{sample}_R1.fastq.gz"]
output = ["qc/{sample}.txt"]
when   = "wildcard.reads_layout != 'ont' && wildcard.reads_layout != 'pacbio'"
shell  = "fastqc {input} -o {output[0]}"
```

短读行使 `assemble` 门控关闭、`qc` 打开；长读行使之相反 — 每个分支一个规则模板，再按样本展开。

**`reads_layout` 词汇表** — 该列在计划时验证；接受 `pe`、`single`、`interleaved`（短读）以及 `ont`、`pacbio`（长读）。其他值会使工作流失败，并列出可接受集合，因为拼写错误会静默关闭所有基于它构建的 `when` 门控。其他元数据列保持自由格式 — 每样本自由格式值请使用 [`metadata_file`](#sample-metadata-metadata_file) 表。

**多文件单元格** — 元数据单元格可携带多个路径（例如每个 flowcell 一个 FASTQ），以 `;` 分隔（JSON 表中也可使用制表符分隔的列表单元格）。它们会规范化为单个以空格连接的值，并作为一个元素**原样**嵌入输入列表；shell 渲染会连接输入列表元素，因此 `flye --nano-raw {input}` 会将所有路径作为独立 shell 标记接收（即 `oxo-flow-varlo` 的 `target_regions` 多文件模式）。仅空格**不会**拆分单元格 — 多个路径请使用 `;`。

**保留列名** — `group` 和 `sample` 不能用作表列：扇出先绑定 `{group}`/`{sample}`，最后绑定元数据键，因此此类列会遮蔽该组每一行的引擎绑定。包含它们的表会在解析时被拒绝 — 请重命名该列（例如 `sample_id`）。

### 示例 {#example_1}

```toml
[[sample_groups]]
name    = "treatment"
samples = ["S001", "S002"]

[[rules]]
name   = "align"
input  = ["raw/{sample}_R1.fq.gz"]
output = ["aligned/{sample}.bam"]
shell  = "bwa mem ref.fa {input[0]} > {output[0]}"
```

生成 `align_treatment_S001` 和 `align_treatment_S002`。

完整队列研究流水线请见 [`examples/gallery/12_cohort_analysis.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/12_cohort_analysis.oxoflow)。

### 组合组与配对 — 重复样本所有权 {#combining-groups-and-pairs-duplicate-sample-ownership}

同一样本可同时出现在用户声明的 `[[sample_groups]]` 条目和 `[[pairs]]` 条目中（例如每个组样本也都与一个对照配对）。这是**合法的** — 组通配符规则和配对通配符规则独立展开 — 且通常静默：每条规则恰好属于一个域（若规则提及 `{experiment}`/`{control}`/`{tumor}`/`{normal}`/`{pair_id}`/…，配对通配符优先，否则使用组通配符），因此组实例绝不会实例化与配对实例相同的规则。工作流加载时，引擎在每个命令中发出一次该警告（issue #1678），且仅当所有权重叠是**真实的**时：展开后，重复样本 ID 的两个不同所有者实例将某规则解析到**相同的具体输出路径** — 随后一个实例被当作已最新而跳过，同时消费另一个实例的数据。运行时读取器的 `when` 路径基于有效运行工作目录（提供时为 `--workdir`，否则为工作流目录）求值，因此 `-d` 运行会看到以该工作目录下文件为门禁的冲突。警告会指出重复样本、两个所有者、冲突规则和精确路径：

```text
WARN oxo_flow_core::config::parse: 1 colliding output path from samples declared by more than one owner (cross-owner instance overlap):
  sample 'S1' (declared by group 'case' and pair 'P1'): rule 'report' writes 'report/S1.html' for both instances — one is skipped as up-to-date while consuming the other's data
```

跨域冲突（如组规则 `report/{sample}.html` 和配对规则 `report/{experiment}.html` 都写入 `report/S1.html`）会同时指出两条规则：`rules 'a' and 'b' write …`。标准队列形状 — 组输入 `[[pairs]]`，每条规则路径均携带完整 `{sample}` 名 — 即使所有权重叠也保持静默，因为每个实例解析到不同路径。若冲突分析本身无法运行（通配符约束正则错误、`values_from` 不可解析），引擎回退到所有权普查并列出所有重复，使 validate/plan 紧接着暴露底层错误。自动发现的样本（`sample_pattern`）输入 `[[pairs]]` 是文档化的配对工作流，而非竞争所有者 — 仅用户声明的组会与配对成员比较（`auto-discovered` 组名本身被[保留](#sample_groups-multi-sample-cohorts)，因此复用引擎组名永远无法绕过所有权比较）。修复真实冲突的方法是为受影响规则的输出路径添加 `{group}`/`{pair_id}` 组件，或保持各域不相交。

### 使用 `sample_pattern` 自动发现 {#auto-discovery-with-sample_pattern}

`[workflow]` 的 `sample_pattern` 从文件系统自动发现样本：

```toml
[workflow]
# Exactly one pattern — uncomment the one that matches your data:
# Paired-end reads (Illumina standard)
sample_pattern = "raw/{sample}_R1.fastq.gz"

# # Paired-end reads (common variant)
# sample_pattern = "raw/{sample}_1.fq.gz"

# # Single-end reads
# sample_pattern = "raw/{sample}.fastq.gz"
```

`sample_pattern` **仅绑定 `{sample}`** — `{config.*}` 占位符会被展开，但其他通配符名称（`{read}`、`{replicate}`、`{lane}` 等）会被 glob 捕获而永不绑定：每个匹配文件都折叠为相同 `{sample}` 值，展开因 `duplicate rule name` 失败。请让模式指向每样本一个文件（双端数据用 R1），并在每条规则的 `input` 中列出配对端。发现的样本按**排序顺序**输出（按字母序，与文件系统目录顺序无关 — `S10` 排在 `S2` 前，因此需要数值顺序时请将样本名补零，如 `S02`），从而确保跨机器的扇出和注入的 `{config.samples_list}` 可复现：

```toml
sample_pattern = "raw/{sample}_R1.fastq.gz"

[[rules]]
name  = "align"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
shell = "bwa mem ref.fa {input[0]} {input[1]} > {output[0]}"
```

`sample_pattern` 支持的通配符：

| 通配符 | 描述 | 匹配示例 |
|---|---|---|
| `{sample}` | 样本标识符 | 从 `SAMPLE_01_R1.fastq.gz` 得到 `SAMPLE_01` |

对于真正的逐读段/逐重复扇出，请通过 [`[[sample_groups]]`](#sample_groups-multi-sample-cohorts)、[`[[pairs]]`](#pairs-experiment-control-pairing) 或 `[[values]]` 显式声明域，并在每条规则中引用额外路径；[`input_groups`](#input-groups-input_groups) 可绑定从文件发现的其他通配符。

发现的域会持久化在检查点中（`sample_pattern_domains`，按声明模式取并集），因此后续 `run`/`dry-run`/`status` 能发现样本文件已消失：实例离开计划，而检查点仍声称其已完成且输出仍在磁盘上。这些孤立完成记录会被报告，绝不会自动删除 — 参见[孤立完成记录](../commands/status.md#orphaned-completions)。恢复文件会重新接纳样本；输入变化则通过输入清单触发规则重新执行。

### 合并多个样本来源 {#merging-multiple-sample-sources}

所有样本来源合并为单个 `{config.samples_list}`：

```bash
# Filesystem auto-discovery
sample_pattern = "raw/{sample}_R1.fastq.gz"

# CSV/TSV file
sample_groups_file = "metadata/samples.csv"

# Ad-hoc via CLI — filters the declared set (unknown names fail);
# declares samples only when the workflow ships none
oxo-flow run pipeline.oxoflow --samples EXTRA_01,EXTRA_02
```

所有来源均去重 — 来自多个来源的相同样本只出现一次。每组样本列表可通过 `{config.samples_<group_name>}` 获取。

这些注入值为**逗号连接字符串**（例如 `"S001,S002"`）：

- 在 `expand_inputs`、`scatter.values_from` 和 `split.values_from` 中，它们按每个值解析（逗号拆分）— 参见[展开输入](#expand-inputs)。
- 在 shell 模板中，`{config.samples_list}` 渲染为逗号连接文本，例如 `for s in $(echo {config.samples_list} | tr ',' ' ')`。

### 样本元数据（`metadata_file`） {#sample-metadata-metadata_file}

每样本元数据在计划时从外部 TSV/CSV/JSON 表加载，可在任意规则的 `input`、`output`、`shell`、`log`、`script`、钩子和 `when` 中通过 `{meta.<column>}` 寻址。这是将 [`metadata`](#sample_groups-multi-sample-cohorts) 的组/配对键机制推广为任意每样本列词汇 — 例如甲基化测序模式 `when = "config.single_end_mode || {meta.endedness} == 'SE'"`、ChIP-seq 抗体扇出（见[输入分组](#input-groups-input_groups)）和 RNA-seq 风格逐样本参数查找：

```toml
[workflow]
name = "methylseq"
metadata_file = "metadata/samples.tsv"  # or .csv, .json
```

**TSV/CSV 格式** — 第一列为样本 ID（必须与 `{sample}` 通配符解析出的值匹配）；其他每个表头均成为一列：

```text
sample    endedness    adapters
SE1       SE           AGATCGGAAGAGCACACGTCTGAACTCCAGTCA
PE1       PE           AGATCGGAAGAGCGTCGTGTAGGGAAAGAGTGT
```

**JSON 格式** — 对象列表；`sample` 键标识行（其他键均成为列）：

```json
[
  {"sample": "SE1", "endedness": "SE", "adapters": "AGATCGGAAGAGCACACGTCTGAACTCCAGTCA"},
  {"sample": "PE1", "endedness": "PE", "adapters": "AGATCGGAAGAGCGTCGTGTAGGGAAAGAGTGT"}
]
```

**语义：**

- 该表**仅用于查找** — 不定义样本集合。请为此使用 `sample_groups` / `sample_groups_file` / `sample_pattern`。
- 展开时，每条规则实例依次按 `{sample}` 绑定、`{pair_id}`、`{experiment}` 的顺序解析元数据行（第一个存在对应行的绑定优先）。
- 缺少行或列时，在 shell/输入/输出中渲染为**空**，并在计划时对没有任何行定义的列发出**警告**（与 `{values.name}` 立场相同）。
- 在 `when` 中，元数据值在比较时固化为带引号字面量（`{meta.endedness} == 'SE'` → `'SE' == 'SE'`），在真值位置渲染为 `true`/`false`；缺少行或列时渲染为 `''` / `false` — 门控关闭，因此缺少数据的样本求值为 false，而非运行。
- 当存在元数据表及 `[[sample_groups]]`/`[[pairs]]` 域，**且**引用的列能唯一键控每个实例时，`output` 中的 `{meta.<column>}` 引用才计为**样本域绑定**。对常量列扇出（`batch_{meta.batch}.tsv`）会使 N 个实例写入同一文件，因此该形状保持单实例并由 `lint` 报告。单行元数据表是明确的**常量读取**，即使没有域也可解析。没有样本类绑定且超过一行时，标记保持**字面量**，执行时[占位符门控](../commands/run.md#placeholder-validation-strict-by-default)拒绝规则（即使声明 `singleton = true`）；工作流级常量请使用 `{config.<key>}`。除非规则声明 `singleton = true`，否则 `lint` 将未绑定域情况报告为 [W041](../reference/glossary.md#diagnostic-codes)（它仅抑制 `{meta.*}` — `{sample}`/`{group}` 残留始终是缺陷）。

```toml
[[rules]]
name   = "trim"
input  = ["raw/{sample}_R1.fastq.gz"]
output = ["trimmed/{sample}.fq"]
when   = "config.single_end_mode || {meta.endedness} == 'SE'"
shell  = "cutadapt -a {meta.adapters} {input[0]} -o {output[0]}"
```

元数据路径也可直接作为输入（这些路径是计划时字面量，因此 DAG 边仍按精确路径匹配推导）：

```toml
[[rules]]
name  = "mapping_qc"
input = ["{meta.bam_path}"]
shell = "samtools stats {input[0]} > {output[0]}"
```

### 元数据契约（`workflow.metadata_schema`） {#metadata-contract-workflowmetadata_schema}

元数据表默认仅作查找；`[workflow.metadata_schema]` 将其变为**受检契约**。契约是可选的；省略契约时表保持**自由格式**：无需声明列的内置数据发现 — 重复 ID（`META-003`）和配对冲突（`META-008`）— 报告为**警告**而非错误，因此已有表不会突然开始失败。声明 `[workflow.metadata_schema]`（即使为空表）即选择严格验证：所有非覆盖类发现均成为错误，`validate` 失败，`run` 拒绝启动。`validate --json`、`lint --json` 和 `dry-run --json` 在稳定的 `metadata` 数组中暴露全部发现（错误发现也使 `lint` 失败，退出码 1，计入 `error_count`/`passed`），契约加行的规范摘要会记录到运行检查点的溯源信息中。

```toml
[workflow]
name = "cohort"
metadata_file = "metadata/samples.tsv"

[workflow.metadata_schema]
id_column = "sample"                 # default: "sample"
required_columns = ["batch"]
allow_extra_columns = false          # default: true
coverage = "warn"                    # "off" | "warn" (default) | "error"

[[workflow.metadata_schema.columns]]
name = "batch"
regex = "^b\\d+$"

[[workflow.metadata_schema.columns]]
name = "age"
type = "integer"                     # "string" (default) | "integer" | "float" | "boolean"

[[workflow.metadata_schema.columns]]
name = "library_id"
unique = true

[[workflow.metadata_schema.columns]]
name = "qc"
required = true
enum = ["pass", "fail"]
```

**契约字段：**

| 键 | 类型 | 默认值 | 含义 |
|---|---|---|---|
| `id_column` | string | `"sample"` | 保存行 ID 的 TSV/CSV 表头名和 JSON 对象键。ID 始终必填且非空；重复为 `META-003`。**有 schema 时该列严格校验** — 表头/键必须存在，否则加载失败并指出该列及已声明表头。无 schema 时，默认 `sample` 保留历史上“第一列为 ID”的兼容路径。 |
| `required_columns` | 字符串数组 | `[]` | 每行必须提供非空值的列。 |
| `allow_extra_columns` | boolean | `true` | 为 `false` 时，`columns[].name` + `required_columns` 之外的列为 `META-012`。 |
| `coverage` | `"off"` / `"warn"` / `"error"` | `"warn"` | 表与声明的样本/配对域之间缺口的报告方式（`META-009`、`META-010`、`META-011`）。 |
| `columns` | 表数组 | `[]` | 逐列约束：`name`（必填）、`required`（bool）、`unique`（bool）、`type`、`regex`、`enum`。 |

**值语义：**

- `type = "integer"` 接受有符号 64 位整数（`12`、`-3`）；`"float"` 接受有限浮点数（`3.5`、`-1e-4`）；`"boolean"` 接受 `true` 或 `false`（不区分大小写）。空单元格为**缺失值**，绝非类型错误 — 存在性请使用 `required` / `required_columns`。
- `regex` 使用 Rust 正则语义且**不加锚点** — 全值匹配请写 `^…$`。
- `enum` 值精确比较（区分大小写）。
- `unique` 跨所有行检查非空值；在 ID 列上声明它是冗余的（`META-003` 始终覆盖重复 ID）。
- 声明本身在加载时验证：空 `id_column`、重复列名、无法编译的正则或空 `enum` 列表均失败并报配置错误，指出有问题的键。

**发现**稳定且按行给出（`row` 为元数据表中从 1 开始的数据行；表级发现和内联 `[metadata]` 行为 `null`），携带问题 `column` / `id`，并按 `(code, row, column, id)` 排序：

| 代码 | 严重性 | 含义 |
|---|---|---|
| `META-001` | error¹ | 表头/行缺少必填列。 |
| `META-002` | error¹ | 某行的必填列没有值。 |
| `META-003` | error¹ | 元数据 ID 重复（报告后续行，并指出首次出现的行）。 |
| `META-004` | error¹ | `unique` 列中的值重复。 |
| `META-005` | error¹ | 值不在声明的 `enum` 中。 |
| `META-006` | error¹ | 值不匹配声明的 `regex`（或正则本身无效）。 |
| `META-007` | error¹ | 值不是有效的声明 `type`。 |
| `META-008` | error¹ | 配对冲突：`experiment == control`，或 `pair_id` 重复。 |
| `META-009` | `coverage` | 配对的实验/对照样本没有元数据行（以配对 `pair_id` 为键的行可同时满足两者 — 这是引擎的查找回退）。 |
| `META-010` | `coverage` | 样本组成员没有元数据行。 |
| `META-011` | `coverage` | 元数据行 ID 不在任何样本组和配对域中（配对 ID、实验和对照均计为域 ID，因为 `{meta.*}` 查找会回退到它们）。 |
| `META-012` | error¹ | 列未声明且 `allow_extra_columns = false`。 |

¹ 工作流未声明 `[workflow.metadata_schema]` 时报告为**警告**（自由格式表绝不失败）。`META-001`、`META-002`、`META-004`–`META-007` 和 `META-012` 只能在有 schema 时发出，因为它们依赖声明的必填/类型列或额外列策略。

`coverage = "off"` 对 `META-009`–`META-011` 不发出任何内容；`"warn"`（默认）报告警告并继续；`"error"` 使验证失败并拒绝 `run`。只有存在元数据契约（声明的 `metadata_file` — 即使仅有表头 — 表行，或 schema）**且**声明样本/配对域时才评估覆盖率。`[[sample_groups]]`、`[[pairs]]` 以及 `sample_pattern` / `pairs_pattern` 发现都会创建此类域，因此包含超出声明/发现成员的额外行会报告为 `META-011`；额外行是预期时请设置 `coverage = "off"`（或将 ID 加入域）。没有任何域时，表是纯查找，覆盖率静默。空 ID 是解析错误，会指出数据行，绝不会静默跳过。

**规范元数据摘要。** 每个声明 `metadata_file`（即使仅有表头）、`[workflow.metadata_schema]` 或内联 `[metadata]` 行的工作流都会获得内容摘要 — 对 `{format, schema, rows}` 计算 `sha256:<hex>` — 应用 schema 默认值后物化（`required_columns` 排序/去重，`columns` 按名称排序，枚举值排序）。哈希前按**声明的列类型**规范化值：`integer` 值解析后重新格式化（`007` → `7`），`float` 值解析为有限 `f64` 后重新格式化（`1.50` → `1.5`，`1.0` → `1`），`boolean` 值转小写（`TRUE` → `true`），`string`（或未声明类型）值去除首尾空白并保留大小写。违反声明类型的值按去除首尾空白的文本哈希 — 验证以 `META-007` 报告，但摘要仍可计算。空值被省略，因此空单元格与缺失键是相同逻辑值。行按 `(id, canonical values)` 排序，列按名称排序；行号不属于摘要。因此，在声明类型相同的前提下，摘要对携带相同逻辑行的 TSV、CSV、JSON 来源以及输入行顺序均保持字节稳定，包括包含重复 ID 的表。它记录在运行检查点中，与工作流内容哈希并列，并纳入支持覆盖的 `workflow_resolved_hash`，因此元数据契约或行不同的两次运行绝不会共享同一解析指纹。它通过 `validate --json` / `dry-run --json` 暴露为 `metadata_digest`，`provenance verify` / `provenance attest` 报告并绑定它。它证明运行消费了*哪一张*类型化表 — 而非值在生物学上正确，且 `provenance verify` 不会重新推导它（加载时的表字节未存储在检查点中；参见 [`provenance`](../commands/provenance.md)）。

### 部分配对容忍与仅肿瘤模式 {#partial-pair-tolerance-tumor-only-mode}

支持缺少对照的配对 — `control` 现在可选：

```toml
# Tumor-only CNV calling (no matched normals)
[[pairs]]
pair_id = "T1"
experiment = "T1"
# control omitted → {control} = ""

# Pooled normal via config values
[[pairs]]
pair_id = "T2"
experiment = "T2"
# control = ""  # empty string also works
```

未指定对照时，使用 `{control}` 的规则会收到空字符串。可用 shell 条件或声明式 `[config]` 条目处理：

```toml
[[rules]]
name = "cnv_detect"
input = ["aligned/{experiment}.bam"]
shell = """
if [ -n "{control}" ]; then
    cnvkit.py batch {input} --normal aligned/{control}.bam
else
    cnvkit.py batch {input} --method cbs  # tumor-only mode
fi
"""
```

对于合并正常样本场景，请使用声明式 `[config]` 条目：

```toml
[config]
normal_mode = { default = "pooled", help = "matched, pooled, or none" }
pooled_normal = { default = "results/pooled_normal.bam" }
```

支持的多组学配对模式：

| 场景 | 配对配置 | 对照 |
|---|---|---|
| 匹配肿瘤-正常样本 | `experiment = "T1", control = "N1"` | 必需 |
| 非匹配肿瘤 vs. 合并样本 | `experiment = "T1"` | 无 |
| 仅肿瘤（CNV、体细胞） | `experiment = "T1"` | 无 |
| 双端病例-对照 | `experiment = "CASE", control = "CTRL"` | 必需 |
| 时间序列（无对照） | 两个条目：`experiment = "T0"` 和 `experiment = "T6"` | 无 |

---

## `when` — 条件规则执行 {#when-conditional-rule-execution}

规则的可选 `when` 字段包含针对 `[config]` 值求值的表达式。表达式求值为 **false** 时，规则在执行时跳过（`JobStatus::Skipped`，“condition evaluated to false”）— 它仍留在 DAG 中但不运行。针对逐实例绑定的谓词（`wildcard.<key>`、`{meta.<column>}`）更早，在计划时决定：不匹配的实例绝不进入 DAG，因此 dry-run 和 `validate` 的计数准确反映真实运行将执行的内容。

```toml
[[rules]]
name  = "fastqc"
when  = "config.run_qc"
input = ["raw/sample_R1.fq.gz"]
output = ["qc/sample_fastqc.html"]
shell = "fastqc {input[0]} -o qc/"
```

### 表达式语法 {#expression-syntax}

| 形式 | 示例 | 描述 |
|---|---|---|
| `config.<key>` | `config.run_qc` | 真值检查（true、非零、非空字符串） |
| `config.<key> == "value"` | `config.mode == "WGS"` | 字符串相等 |
| `config.<key> != "value"` | `config.mode != "WES"` | 字符串不等 |
| `config.<key> == true\|false` | `config.skip == false` | 布尔相等 |
| `config.<key> > N` | `config.min_cov >= 20` | 数值比较（`>`、`>=`、`<`、`<=`） |
| `len(config.<key>)` | `len(config.gene_sets) > 0` | 元素计数比较：数组项、字符串字符或表键，与数值阈值比较（`==`、`!=`、`>=`、`<=`、`>`、`<`）——整数或小数数字（裸写或带引号，如 `'3'`）、数值型 `config.<key>` 值，或逐实例 `wildcard.<key>` / `{meta.<column>}` 值（固化为带引号的数字）。缺少键计为 0。裸 `len(config.<key>)` 在非空时为真。注意裸 `config.<key>` 数组即使为空也为真 — `len(...) > 0` 才是“列表非空”门控。非数值阈值（例如 `'few'`）是 lint 警告（W029）且始终求值为 false — 规则像任何为假的门控一样被剪除，绝不中断计划期 |
| `file_exists("path")` | `file_exists("panel.bed")` | 文件存在性测试。相对路径相对于**工作流根目录**（工作流文件所在目录）解析，而不是进程工作目录；所有求值位置（计划期、执行期复查、配置变更分析）都使用同一解析方式。在逐实例谓词（`wildcard.<key>` / `{meta.<column>}`）中，它会在**计划期**求值——构建 DAG 时实例集合已固定，因此运行中途生成的文件不能裁剪实例。当逐实例规则的 `file_exists` 目标缺失（或运行期读取器只看到陈旧待定输出）而使实例被丢弃时，发出 `W047` 警告，指出规则、`wildcard.*`/`{meta.*}` 上下文、条件、展开后的具体缺失路径和生产者归属——只有正向、非待定的缺失目标会提供预创建建议（`!` 下的缺失目标已经满足，因此省略）；待定输出匹配已展开的具体实例路径（不是原始模板），包括 `!` 下的陈旧待定读取也以待定输出措辞（而非预创建措辞）警告；运行时 `output_pattern` 使用方使用运行期措辞，`dry-run --json`/`run --json` 在 `plan_warnings` 中暴露这些发现。不含通配符的规则级 `when` 不会在计划期过滤，也不会发出 W047。规避方式：在规划前预创建正向缺失路径，安排输入使其在门控求值时存在，或改用计划期值（`{meta.*}`/`config.*`）或执行期 `config` 门控 |
| `reads_count("path")` / `wc_lines("path")` / `file_size("path")` | `reads_count('trimmed/{sample}.fq.gz') > config.min_reads` | 数据相关门控 — 执行时统计 FASTQ 记录（4 行记录，纯文本或 `.gz`）、解压后内容的文本行数（纯文本或 `.gz`），或 **运行工作目录**中的文件字节数。参见[数据相关 `when` 门控](#data-dependent-when-gates) |
| `regex_extract("path", "pattern", group?)` | `regex_extract('alignment/{sample}.flagstat', '(\\d+) \\+ \\d+ mapped', 1) > config.min_mapped_reads` | 数据相关门控 — 从文本报告首次正则匹配中解析数字。`group` 默认为 0（整个匹配，此时模式必须匹配裸数字）；使用组 1 及以上可提取嵌入周围文本的数字（samtools flagstat 的 mapped 计数、bcftools-stats 记录数）。捕获文本必须可解析为整数或有限小数（`92.7`、`1.5e-3`）；执行时缺文件、无匹配或非数字捕获均失败关闭。捕获数字与 `len(...)` 采用相同的数值阈值——数字字面量（裸写或带引号）、数值型 `config.<key>`，或逐实例 `wildcard.<key>` / `{meta.<column>}` 值。调用格式错误（元数错误、组非数字、模式无法编译）会被 `lint` 标记为 W030，并在计划期使 `run`/`dry-run` 失败 |
| `json_value("path", "field")` | `json_value('qc/{sample}.json', 'summary/after_filtering/total_reads') > config.min_reads` | 数据相关门控 — JSON 报告中的一个数字。字段是去掉开头斜杠的 JSON Pointer：各层级以斜杠分隔，列表项从 0 计数。执行时缺文件、缺字段、JSON 损坏以及非数字值均失败关闭。参见[数据相关 `when` 门控](#data-dependent-when-gates)。格式错误的调用会被 `lint` 标记为 W048，并在计划期使 `run`/`dry-run` 失败 |
| `wildcard.<key> == "value"` | `wildcard.control != ""` | 逐实例通配符比较（`pair_id`、`experiment`、`control`、`tumor`、`normal`、`experiment_type`、`tumor_type`、`group`、`sample`，以及 `[[pairs]]` / `[[sample_groups]]` 上声明的任意 `metadata` 键、`[[values]]` 表名和规则自身的 `scatter.variable`）— 配对/组/值实例在 DAG 构建时按每个展开组合过滤（不匹配的实例绝不进入 DAG，类似 snakemake 的 morphing）；规则自身的 `scatter.variable` 在该过滤之后绑定，因此不匹配的 scatter 实例留在 DAG 中，并在计划和执行时报告为 `skip-when-condition` / 被跳过，而不是在展开时被丢弃（包括同时按配对/组/值扇出的规则）。运行时读取器路径在计划和执行时基于运行工作目录解析，或在未知工作目录时延迟 |
| `{meta.<column>} == "value"` | `{meta.endedness} == 'SE'` | 逐实例样本元数据比较（参见[样本元数据](#sample-metadata-metadata_file)）— 计划时按实例固化并求值；门控为 false 的实例绝不进入 DAG。比较或 `len(...)` 操作数中缺少行或列时渲染为 `''`（关闭门控） |
| `!<expr>` | `!config.skip` | 逻辑非 |
| `<expr> && <expr>` | `config.run_qc && config.min_cov >= 20` | 逻辑与 |
| `<expr> \|\| <expr>` | `config.wgs \|\| config.wes` | 逻辑或 |
| `(<expr>)` | `(config.a && config.b) \|\| config.c` | 分组 |

任何其他标记 — 如 `params_mode` 这样的裸标识符，或未知函数调用 — 都是验证**错误**（E018）。E018 仍会标记裸标识符，但求值器不再把无法识别的原子视为 true：它无法解码的原子会失败关闭（条件求值为 false，规则不运行），因此拼写错误的条件门控会在 validate/lint 阶段被发现，而不是静默运行。配置键请引用为 `config.<key>`，或使用带引号字面量、`{...}` 占位符或内置函数之一。E018、W030 和 W048 会在计划期（以及 web 运行准入）以 `workflow has invalid when conditions — fix before running: …` 标题使 `run` 和 `dry-run` 失败，因此拼写错误的条件会在规划任何规则之前被捕获。

带花括号的操作数形式 `{config.<key>}` 与 `{wildcard.<key>}` 被接受（issue #1717）：可作为任一侧的比较操作数（`{config.mode} == 'b'`、`'y' == {config.mode}`）、`len(...)` 的参数（`len({config.samples}) > 0`），或整个真值项 — 单独出现、`!` 之后、括号内，或与 `&&`/`||` 组合（如 `{config.run_qc}`、`!{wildcard.feature}`）；它们不会触发 E018。比较两侧的操作数按对称方式解码：`{config.<key>}`、`config.<key>`、`{wildcard.<key>}`、`wildcard.<key>`、带引号字面量以及裸数字/`true`/`false` 均可出现在任意一侧（`'y' == {config.mode}`、`true == {config.off}`、`2 == len(...)`）；带引号的 `'{config.mode}'` 始终是字符串字面量。支持 config 对 config、config/wildcard 对 wildcard 的比较（config 按类型比较 — 布尔、数字（整数与浮点可互比）、字符串；wildcard 按数字优先的字符串比较），缺失或未绑定的操作数会使该比较对**每种**运算符（包括 `!=`）都为 false。`len(...)`、`regex_extract(...)` 和运行时读取器中的数值阈值接受数字字面量（整数或小数，裸写或带引号）、数值型 `config.<key>` 值，以及逐实例 `wildcard.<key>` / `{meta.<column>}` 值。未识别的原子、格式错误的标记，或与非数值阈值的比较（包括 `len(...)`、`regex_extract(...)` 和运行时读取器）会失败关闭（求值为 false — 规则不运行；非数值的 `len(config.<key>)` 阈值同时是 lint 警告 W029）；仍含有未展开 `{...}` 占位符的条件（例如没有展开上下文的逐实例 `{sample}`）保持存活（保守求值为 true）。花括号内的空白被容忍。在逐实例扇出（`pairs`/`groups`/`values`）中，带花括号或裸写的 `wildcard.<key>` 操作数与裸形式一样按实例固化。

单引号或双引号字符串参数内的括号和运算符文本是数据，而非表达式语法。例如，`(config.platform == 'nanopore') || (config.platform == 'illumina' && regex_extract('f.txt', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped)` 严格按所写分组：带引号正则模式内的捕获组和转义字面量 `\(` 不影响分组 — 表达式中的正则括号应写为 `\(`/`\)`（在 TOML 基本字符串 `when` 中，像处理任何正则反斜杠一样写为 `\\(`/`\\)`）；不需要 `\x28` 变通。查找参数结尾时也会正确处理参数内转义引号（`\"`）和转义反斜杠（`\\`）。带未终止字符串的表达式格式错误并求值为 false（失败关闭），包括位于分组或复合条件内部时。

### 数据相关 `when` 门控 {#data-dependent-when-gates}

运行时函数 `reads_count(path)`、`wc_lines(path)`、`file_size(path)`、`regex_extract(path, pattern, group?)` 和 `json_value(path, field)` 可让 `when` 门控检查同一运行中较早生成的文件 — 例如在裁剪后的 FASTQ 记录过少时跳过该样本的变异检测：

```toml
[[rules]]
name  = "call_variants"
when  = "reads_count('trimmed/{sample}.fq.gz') > config.min_reads"
input = ["trimmed/{sample}.fq.gz"]
output = ["variants/{sample}.vcf.gz"]
shell = "caller --input {input[0]} --output {output[0]}"
```

- **路径解析** — 相对路径基于运行**工作目录**拼接；绝对路径原样通过。读取前，`{sample}` 等通配符从实例上下文展开。计划期预览/提交门禁会将这些相对路径基于同一运行**工作目录**解析（或在未知工作目录时延迟），绝不会使用引擎进程的当前工作目录；缺失文件在计划期仍会延迟。当 `--workdir` 与工作流目录不同时，随工作流提供的文件自动锚定：相对环境文件规范（`conda`/`mamba`/`pixi`/`venv_requirements`）、规则脚本、`input_groups` 扫描模式和 `[[references]].source` 均相对于工作流目录解析。规则命令中的 `{input}` / `{log}` 仍相对于工作目录 — 数据和日志从运行当前目录寻址（与新鲜度门控和引擎日志目录创建一致），因此请将 `--workdir` 指向存放数据的目录。
- **阶段语义** — 在*计划时*，若运行时函数原子的文件缺失 — 或该文件是本次运行的输出但仍保留上次运行的陈旧值 — 则延迟判定（`true`，规则留在计划中，因为其生产者可能尚未运行）；在*执行时*，缺失或不可读文件失败关闭（`false`，跳过规则）。延迟通过 `!`、`&&`、`||` 和括号传播（三值逻辑），因此取反或链式门控绝不会仅因目标文件尚未就绪而在计划时被裁剪。`oxo-flow dry-run` 因此绝不会因门控目标文件尚不存在而裁剪规则。
- **逐实例谓词中的 `file_exists`** — `wildcard.<key>` / `{meta.<column>}` 条件在计划时决定（构建 DAG 时实例集固定），且 `file_exists` 是当场决定的计划时原子，而非延迟读取器。当正向缺失目标（或运行时读取器读到陈旧待定输出，包括通配符化的生产者输出）关闭此类逐实例门控时，展开会发出 **W047**，指出规则、`wildcard.*`/`{meta.*}` 上下文和值、条件、展开后的具体缺失路径及生产者归属。待定路径和 `produced_by` 使用按域值（样本组、配对、`[[values]]`、scatter）展开的具体实例输出，绝不使用原始模板：仅有 `S1` 时，`out/{sample}.txt` 实例化为 `out/S1.txt`，不会将 `out/summary.txt` 标为待定或归因于生产者。`!file_exists(...)` 下的缺失目标既不报告也不提供预创建，因为缺失已满足取反；相反，在取反的运行时读取器下读取陈旧待定输出（例如 `!(wc_lines('counts.txt') > 100)`）会以非预创建的待定输出措辞报告。规则级待定检测同样使用具体实例输出。运行时 `output_pattern` 实例化以运行时阶段措辞发出相同警告，且 `run --json` 包含它。`dry-run --json` 和 `run --json` 在 `plan_warnings` 下暴露这些记录；重复展开会对相同警告去重，每次展开最多 100 条不同警告。其他展开通配符的命令（`validate`、`lint`、`touch`）运行时也可能出现一次 `tracing::warn!` 行。非通配符的规则级 `when` 不会从计划中丢弃，也绝不发出 W047（参见[条件规则](../how-to/conditional-rules.md)）。
- **格式** — `reads_count` 统计纯文本或 gzip 文件中的 4 行 FASTQ 记录（记录数截断 — 末尾部分记录不计入）；`wc_lines` 流式统计纯文本或 gzip 文件**解压后**内容的行数（与 `reads_count` 相同的 `.gz` 检测）；`file_size` 返回字节长度。这些函数暂不支持 BAM/CRAM 输入（需要 BGZF 解析器，而非行数运算）。
- **正则提取** — `regex_extract(path, pattern, group?)` 读取整个文件（纯文本或 `.gz`，最多 16 MiB）并取**首次**正则匹配；捕获文本（默认组 `0` 为整个匹配，或显式捕获组）必须可解析为整数或有限小数（`92.7`、`1.5e-3`）。匹配按行进行（自动应用 `(?m)`），因此 `^` 和 `$` 按行锚定。模式 `{}` 量词、`[]` 字符类或带引号参数内的逗号不会拆分参数。带引号模式内的括号 — 捕获组和 `\(` / `\)` 等转义字面量 — 绝不影响 `when` 分组或运算符拆分。提取值与数值阈值——数字字面量（裸写或带引号）、数值型 `config.*` 值，或逐实例 `wildcard.*` / `{meta.<column>}` 值——的比较方式与计数函数完全相同；小数阈值按原值使用，绝不取整。非数值阈值失败关闭；对 `len(config.<key>)` 还会被标记为 W029。
- **JSON 字段** — `json_value(path, field)` 读取 JSON 报告（纯文本或 `.gz`，最多 16 MiB）中的一个数字。字段给出到达该值的路径，各层级以斜杠分隔：`auc`、`summary/after_filtering/total_reads`、`samples/0/depth`（列表项从 0 计数）。它是去掉开头斜杠的 JSON Pointer（RFC 6901），因此名称中的斜杠写作 `~1`，波浪号写作 `~0`；点号无需转义。通配符在路径中展开，在字段中不展开。值必须是数字，或内容为数字的文本（`"92.7"`）。整数精确比较；绝对值达到 2^63 的数字无法容纳，也不会被取整。此类数字、布尔值、其他文本、`null`、列表、表、缺失字段以及损坏的 JSON（`NaN` 不是 JSON）都会使比较对每种运算符（包括 `!=`）为 false。对 JSON 应优先使用它而非 `regex_extract`：模式的首次匹配取决于字段顺序。格式错误的调用会被标记为 W048。
- **变化跟踪** — 记录的判定参与配置变化重放：改变此类门控引用的阈值（如 `config.min_reads`）只会重新求值判定实际翻转的实例，已完成且未变化的实例豁免。
- **检查点记账** — 判定存储在检查点的 `when_verdicts` 映射中。求值为 `false` 的门控是跳过，而非失败：规则绝不进入 `failed_rules`（陈旧条目会被修剪），`status` 在 *Skipped (when condition false)* 下报告（`--json` 中为 `skipped_by_when`），`report --r-data` 以 `skipped_by_when` 写入 `metrics.tsv`。
- **范围** — 只有 `when` 字符串可调用这些函数；`shell`、`input` 和 `output` 不能在计划时读取文件系统。

### 未绑定的通配符键求值为 false {#unbound-wildcard-keys-evaluate-false}

若某实例的 `wildcard.<key>` 谓词所引用键**未绑定** — 例如一个组未声明 `input_type` 元数据，而另一个组声明了 — 则对*每种*运算符（`==`、`!=`、`>`、`<`、…以及裸真值）均求值为 **false**。条件不成立，因此该实例永不运行。这使得即使其他队列完全省略该键，`when = "wildcard.input_type == 'srr'"` 仍将规则限定于 SRA 队列。

> **注意：**这是行为契约，而非疏漏。历史上未绑定比较求值为 `true`，导致 SRA 下载规则针对 FASTQ 队列的字面 `{accession}` 占位符运行（真实事故）。`oxo-flow lint` 将 `when` 中引用任何配对/组、`[[values]]` 或 scatter 变量都无法绑定的键标记为 **W027** 警告 — 此类规则永不运行。

逐实例配对/组 `wildcard.<key>` 和 `{meta.<column>}` 绑定在展开时固化到保留规则的 `when` 中，因此执行时复查会重新求值完全相同的逐实例判定；仅配置谓词继续像以前一样在执行时门控。规则自身的 `scatter.variable` 不会固化：每个 scatter 实例在计划时和执行时对自身合并绑定解析 `wildcard.<scatter_var>`，因此不匹配的 scatter 实例留在 DAG 中，并报告 `skip-when-condition` / 被跳过，而不是在展开时被丢弃——包括规则同时按配对、样本组或 `[[values]]` 扇出的情况。

### 被 `when` 跳过的实例与下游使用方 {#when-skipped-instances-and-downstream-consumers}

配对/组级门控会在展开时裁剪不满足条件的实例，但通过 `expand_inputs` 对 `config.pairs_list` 扇出输入的下游**队列使用方**仍会把每个配对的具体路径固化到 `rule.input` — 包括从未运行的实例路径。引擎分两层弥合此差距：

- **固化输入** — 被 `when` 跳过实例的输出路径会从使用方的固化输入列表中删除，并给出指出被删路径的警告（`expand_inputs entries dropped: no live producer instance declares these paths`；使用方自身的仅配置 `when` 在计划时已判定为 false 时抑制 — 见下文）。比较会展开两侧的 `{config.*}` 标记（记录的生产者输出保持原始形式），因此 `ref_{config.genome}.fai` 等模式也能正确删除。完整列表保留在 `expand_inputs_baked` 溯源中（配置已展开，与快照遍历比较方式一致），因此快照失效仍跟踪每个声明条目。
- **全运行计划** — 若某**硬 `input`** 组的每个生产者都被 `when` 门控为 false（且输入未预建于磁盘、非 `optional = "any"`），使用方会从全运行执行计划中裁剪，并附注记（“rule … is unreachable — its upstream is when-gated false”），而非在运行时因文件缺失失败。相同的死亡传播已应用于 `--target` 运行，未给目标时同样适用。`expand_inputs` 通道 — 包括计划展开固化到 `input` 的具体路径（`expand_inputs_baked`）— 均为**汇集**：唯一生产者被 `when` 门控为 false 的通道在运行时展开为空，绝不裁剪使用方（oxo-flow-rnaseq 的 `multiqc` 回归）。被 `when` 门控的规则本身留在计划中：执行器求值其 `when`，并恰好计为跳过一次。

固化输入删除是**存活生产者感知**的：仅当无存活最终 DAG 实例声明相同路径时，才从固化输入列表删除已记录的 when-skipped 路径。互补的 `when` 门控生产者孪生项（如配对模式 `mutect2` 和仅肿瘤 `mutect2_tumoronly` 声明相同 `calls.vcf.gz`）是此形状的常见情形 — 被否决孪生项的记录绝不能删除其存活孪生项将满足的条目。某条目被删除时（DAG 中无任何存活生产者拥有该路径），它仍保留在 `expand_inputs_baked` 中作为快照失效溯源。

若**每个**展开条目均被删除，使用方会以空 `{input}` 参数执行 — 因此计划会失败，并以验证错误指出规则。请修正生产者的 `when` 条件/配置，使存活实例覆盖这些路径，或为使用方提供后备输入。例外：使用方自身的 `when` 是仅配置条件（无 `wildcard.`/`{meta.` 项）且已在计划时求值为 false 时，使用方永不执行 — 跳过空输入错误，并抑制该规则的删除警告。

避免对两条规则均声明的输出路径使用 `expand_inputs`，除非两者是互补的 when 门控（重复所有者形状 lint [W033](../commands/lint.md) 会警告其他形状）。在 `run` 侧，若缺失输入的唯一剩余生产者实例在扇出时被其 `when` 否决，则豁免缺失来源门控 — 展开会将被否决实例的声明输出记录到 `when_skipped_outputs`（包括在运行时实例化中被否决的延迟 `output_pattern` 使用方组合），门控豁免其中发现的任何缺失模式，并在比较时配置展开，使带 `{config.*}` 的记录模式匹配其展开后的门控形式。该文件属于在此队列中永不运行的规则。

```toml
[[pairs]]
pair_id = "P1"
experiment = "Pt01_T"
control = "Pt01_N"

[[pairs]]
pair_id = "P2"
experiment = "Pt02_T"   # tumor-only: {control} expands empty

[[rules]]
name = "fit_purity"
input = ["raw/{pair_id}.txt"]
output = ["ascat/{pair_id}/purity_ploidy.tsv"]
when = "wildcard.control != ''"   # P2 instance never enters the DAG

[[rules]]
name = "ascat_cohort"
input = []
expand_inputs = [
  { pattern = "ascat/{pair_id}/purity_ploidy.tsv",
    variables = { pair_id = "config.pairs_list" } },
]
output = ["cohort/purity_ploidy_summary.tsv"]
shell = "cat {input} > {output}"   # receives only P1's path
```

若要从一开始将队列扇出限定为真正配对的 ID，请使用注入的 `config.paired_pairs_list` / `config.paired_pairs_count` 变量（参见 [`[[pairs]]`](#pairs-experiment-control-pairing)）。

**`wildcard.*` 是仅用于 `when` 的词汇。** 点号形式不是 shell 占位符 — 引擎的占位符语法是裸 `{name}`，因此 `shell` 中的 `{wildcard.input_type}` 按字面渲染。组/配对元数据键以裸占位符（`{input_type}`）进入 shell；当规则按 `{group}`/`{sample}` 扇出时在计划时按实例固化。不按样本扇出的规则没有可固化的绑定，因此这些键保持字面量（这些情况请使用 `input_groups` 或 `{meta.<column>}`）。

### `{meta.<column>}` 真值与布尔列 {#metacolumn-truthiness-and-boolean-columns}

在裸真值位置（`when = "{meta.do_qc}"`），元数据值按 shell 风格真值固化为 `true`/`false`：**非空、非 `false` 且非 `0` 时为 true** — 因此 `"0"`、`""` 和 `"false"` 关闭门控，其他所有值（包括 `"foo"`）打开门控。对于严格布尔列，请改用比较形式，使任何意外值落到*不覆盖*，而非同时打开 markdup/nomarkdup 配对的两个分支：

```toml
# strict per-sample boolean (recommended for true/false columns)
when = "config.mark_duplicates || {meta.mark_duplicates} == 'true'"
```

缺少行或列时，在真值位置渲染为 `false`，在比较中渲染为 `''` — 始终关闭门控，绝非未绑定标记。因此 `{meta.x} == ''` 是官方的**缺失防护**惯用法：它为“列存在”分支设置门控，并对缺少该列的行干净地关闭。

### 示例 {#example_2}

```toml
[config]
run_annotation = true
min_coverage   = 30
mode           = "WGS"

[[rules]]
name = "vep_annotate"
when = 'config.run_annotation && config.min_coverage >= 20'
# ...

[[rules]]
name = "wgs_coverage"
when = 'config.mode == "WGS"'
# ...
```

完整示例请见 [`examples/gallery/11_conditional_workflow.oxoflow`](https://github.com/Traitome/oxo-flow/blob/main/examples/gallery/11_conditional_workflow.oxoflow)。

---

## 依赖解析 {#dependency-resolution}

依赖自动推导：若规则 B 的 `input` 列出规则 A `output` 中出现的文件，则 B 依赖 A。

```toml
[[rules]]
name = "step1"
output = ["intermediate.txt"]
# ...

[[rules]]
name = "step2"
input = ["intermediate.txt"]   # depends on step1
# ...
```

无需显式声明依赖。

---

## 生物类型契约（`[types.*]`） {#biological-type-contracts-types}

可选类型系统为流经 DAG 边的文件附加**生物数据契约** — 格式、排序、伴随索引、参考基因组版本、压缩、读段组和可扩展属性。契约在任何计算前静态检查：输出违反使用方声明类型的生产者会使 `oxo-flow validate` 失败（错误），并使 `oxo-flow run` 在预检中以 `[TYPE-0xx]` 诊断中止（参见 [TYPE-001..010](diagnostics-engine.md#biological-subtyping-violations-type-)）。诊断附带修复提示；修复为机械操作时，它们会合成命令（如 `samtools view -b` 或 `samtools sort`）；TYPE-004 和 TYPE-007 仅提供建议。另有三个代码为*建议性*：`TYPE-008` 标记有类型的使用方而其生产者未声明任何 `[types]`；`TYPE-009` 标记使用方声明 `reference_build` 而生产者省略；`TYPE-010` 标记双方均声明类型但没有输出通道名与输入通道名配对的边。三者均将无法验证的边（契约缺失或无法配对，而非不匹配）报告为警告，绝不使运行失败。

### 命名类型声明 {#named-type-declarations}

在顶层 `[types.<name>]` 表下声明可复用契约：

```toml
[types.raw_sam]
format = "sam"
sort_order = "unsorted"

[types.sorted_bam]
format = "bam"
sort_order = "coordinate"
index = "bai"
```

名称自定（由规则引用，不从文件推导）。`format` 是唯一必填字段；完整字段集：

| 字段 | 值 | 含义 |
|---|---|---|
| `format` | `fastq`（`fq`）、`sam`、`bam`、`cram`、`vcf`、`bcf`、`bed`、`gtf`、`gff`/`gff3`、`fasta`（`fa`、`fna`）、`h5ad`、`rds`、`parquet`、`tsv`（`txt`）、`generic` | 必填。生物文件格式类别 |
| `sort_order` | `unsorted`、`queryname`、`coordinate`、`unknown` | 比对/变异文件内的记录顺序 |
| `index` | `bai`、`csi`、`crai`、`tbi`、`fai` | 文件必须伴随的索引文件 |
| `reference_build` | String（例如 `"GRCh38"`） | 生成数据所依据的参考基因组版本 |
| `compression` | `none`、`gzip`、`bgzip`、`zstd` | 文件的块/流压缩。BAM 按规范使用 BGZF，因此声明普通 `bam` 的生产者已满足使用方的 `compression=bgzip` 要求。CRAM *不是* BGZF（其容器采用自身的块级 gzip/bzip2/LZMA 封装，没有 BGZF `BC` 额外字段），因此 CRAM 生产者必须显式声明压缩；其他格式也需如此 |
| `read_groups` | Table：`{ required = true, fields = ["ID", "SM", ...] }` | 使用方要求的 `@RG` 头元数据 |
| `attributes` | string → string 映射 | 可扩展契约属性（例如 `variant_type = "germline"`） |

### 使用 `[rules.types]` 标注规则 {#annotating-rules-with-rulestypes}

通过 `[rules.types]` 表为规则通道附加契约。`inputs` 和 `outputs` 将**通道**映射到*类型表达式*。通道名为 `default`（没有逐通道拆分时覆盖规则文件列表），或来自生产者输出映射与使用方输入映射（按惯例为共享路径片段，例如输出文件名 `out.bam`）：

```toml
[[rules]]
name = "align"
output = ["out.sam"]
shell = "bwa mem ref.fa reads.fq > out.sam"
[rules.types]
outputs = { default = "raw_sam" }        # named-spec reference

[[rules]]
name = "call_variants"
input = ["out.sam"]
output = ["calls.vcf"]
shell = "gatk HaplotypeCaller -I out.sam -O calls.vcf"
[rules.types]
inputs = { default = "sorted_bam" }      # producer declared SAM; TYPE-001 + TYPE-002 fire
```

多输出规则按通道标注每个文件 — 此处通道键即双方列出的共享路径：

```toml
[rules.types]
outputs = { "out.bam" = "my_bam", "out.tsv" = "my_tsv" }
```

### 内联类型表达式 {#inline-type-expressions}

类型表达式可不引用 `[types.*]` 表，而以内联 `FORMAT[key=value, ...]` 书写：

```toml
[rules.types]
outputs = { default = "GVCF[compression=bgzip]" }
inputs  = { default = "BAM[sort_order=coordinate,index=bai]" }
```

内联属性键接受与表形式相同的字段（`sort_order`、`index`、`reference_build`、`compression`、`attributes`）。特殊拼写 `gvcf` 是内置别名：解析为 `vcf` 并预置属性 `variant_type = "germline"`，因此普通 `VCF` 生产者若向 `gvcf` 使用方供数，会以 `TYPE-007` 失败，直至生产者声明相同属性。

### 检查内容 {#what-is-checked}

检查器遍历 DAG 中每条生产者 → 使用方边，并累积格式（`TYPE-001`）、排序顺序（`TYPE-002`）、伴随索引（`TYPE-003`）、参考基因组版本（`TYPE-004`）、读段组（`TYPE-005`）、压缩（`TYPE-006`）和属性（`TYPE-007`）违规；通道引用未匹配任何 `[types.*]` 声明（或内联规范无法解析）时报告 `TYPE-UNKNOWN`。检查器无法证明的边以建议性 `TYPE-008`（有类型的使用方对应无类型生产者）、`TYPE-009`（使用方指定构建而生产者省略）和 `TYPE-010`（双方有类型但无通道名配对）报告；这些是警告而非失败，因此部分标注的工作流仍可运行。通道语义：相同通道名始终匹配；任一方只声明一个通道时 `default` 匹配；双方各只有一个通道时，共享输出/输入路径也匹配。除静态检查外，`oxo-flow test` 深度检查（`D005`）会读取磁盘上现有输入文件的头部并与声明契约比较 — 参见 [生物类型违规](diagnostics-engine.md#biological-subtyping-violations-type-) 获取包含强制转换提示的完整诊断表。

---

## `transform` — 统一 Scatter-Gather 算子 {#transform-unified-scatter-gather-operator}

`transform` 算子将 split → map → combine 模式统一为单条规则声明，类似 dplyr 的 `group_by() %>% summarize()` 或 pandas 的 `groupby().apply()`。

### 结构 {#structure}

```toml
[[rules]]
name = "variant_calling"
input = ["aligned/sample.bam"]
output = ["variants/sample.vcf.gz"]

[rules.transform.split]
by = "chr"
values_from = "config.chromosomes"

[rules.transform]
map = "gatk HaplotypeCaller -R {config.reference} -I {input} -L {chr} -O {output}"
cleanup = true

[rules.transform.combine]
shell = "gatk GatherVcfs $(for f in {chunks}; do echo \"-I $f \"; done) -O {output}"
```

### Split 配置 {#split-configuration}

| 字段 | 类型 | 描述 |
|---|---|---|
| `by` | String | **必填**。拆分变量名（例如 `"chr"`、`"sample"`）。空或缺失为 E023 错误 |
| `values` | Array | 直接给出拆分值列表 |
| `values_from` | String | 引用配置变量（例如 `"config.chromosomes"`）。引用解析为空列表为 E023 错误 |
| `n` | String | map 实例数 — 拆分值为标签 `"0"`、`"1"`、…、`"n-1"`。它**不**划分输入数据。必须为不大于 100,000 实例展开上限的正整数；零、负数、非整数和超限值均为 E023 错误 |
| `glob` | String | 从文件发现拆分值的 glob 模式。匹配零文件为计划时错误 |

`values`、`values_from`、`n`、`glob` 至少需要一个 — 无来源的拆分为 E023 错误。

优先级：`values` → `values_from` → `n` → `glob`

!!! warning "拆分值是标签，而非数据分区"

    引擎绝不读取、切片或分块声明的输入。它按每个拆分值重复规则，并在 `{split_var}` 出现的任何位置替换该值。当 `n = "3"` 且 `input = ["in.txt"]` 时，map 命令以**相同输入**运行三次：

    ```text
    process in.txt > .oxo-flow/chunks/chunk/0.txt
    process in.txt > .oxo-flow/chunks/chunk/1.txt
    process in.txt > .oxo-flow/chunks/chunk/2.txt
    ```

    分配工作是 map 命令的职责：它必须使用拆分值选择自己的分片（如逐染色体调用使用 `-L {chr}`），或规则的 `input` 必须*就是*拆分值（`input = ["{chr}"]`），使每个实例读取自己的文件。引擎绝不切片文件，嵌入更长路径的拆分变量（`shard_{chr}.txt`）保持字面量。单独使用 `n = "3"` 两者都做不到。

### Combine 配置 {#combine-configuration}

| 字段 | 类型 | 描述 |
|---|---|---|
| `shell` | String | 合并块的 Shell 命令 |
| `aggregate` | Boolean | 启用自动聚合 |
| `method` | String | 聚合方法：`"concat"` 或 `"json_merge"` |
| `header` | String | concat 聚合的头行 |

### 内置变量 {#built-in-variables}

| 变量 | 展开为 |
|---|---|
| `{split_var}` | 当前拆分值（例如 `{chr}` → `"chr1"`） |
| `{chunks}` | 所有块输出组成的空格分隔列表 |
| `{input}` | 块输出 — 与 `{chunks}` 相同（combine 中） |
| `{output}` | 原始规则输出（combine 中） |

### 模式 {#modes}

**模式 A：Split → Map → Combine**

带显式合并命令的经典 scatter-gather：

```toml
[rules.transform.split]
by = "chr"
values_from = "config.chromosomes"

[rules.transform]
map = "gatk HaplotypeCaller -R {config.reference} -I {input} -L {chr} -O {output}"

[rules.transform.combine]
shell = "gatk GatherVcfs $(for f in {chunks}; do echo \"-I $f \"; done) -O {output}"
```

**模式 B：Split → Map（无 Combine）**

不合并的并行处理 — 每次拆分产生独立输出：

```toml
[rules.transform.split]
by = "chr"
values_from = "config.chromosomes"

[rules.transform]
map = "samtools flagstat {input} > {output}"
# No combine section
```

**模式 C：Split → Map → Aggregate**

自动聚合（concat 或 json_merge）：

```toml
[rules.transform.split]
by = "chunk"
n = "5"

[rules.transform]
map = "process {input} > {output}"

[rules.transform.combine]
aggregate = true
method = "concat"
```

### 清理 {#cleanup}

当 `cleanup = true` 时，整个运行成功结束后自动删除块文件（空块目录也会移除）：

```toml
[rules.transform]
cleanup = true
```

失败的运行保留块以便调试。清理会在每个生成块的 map 规则上记录**墓碑**（与 `temporary = true` 使用的按设计删除标记相同）：后续运行跳过 map 规则并保持 combine 完成状态；当 combine 必须再次运行时（其输出被删除、输入变化等），通过向上级联重新生成它们，随后清理。这可防止严格 `resume` 输出验证把引擎删除的块误判为缺失产物。

### 失败与重试逻辑 {#failure-and-retry-logic}

在 scatter-gather 过程中，失败在块（map）级别处理：

- 若单个块失败，仅按规则的 `retries` 设置重试该块。
- 兄弟块继续并行处理。
- 所有块成功前 combine 不执行。若任何块穷尽重试后仍失败，则取消 combine。

### 展开规则命名 {#expanded-rule-naming}

Transform 规则展开为：

- Map 规则：`{rule_name}_{split_value}`（例如 `variant_calling_chr1`）
- Combine 规则：`{rule_name}_combine`（例如 `variant_calling_combine`）

### 生成规则语义 {#generated-rule-semantics}

引擎不会从默认规则合成 map/combine 规则：每个生成规则都是作者声明规则的**克隆**，只替换算子拥有的字段。作者设置的每个其他字段都会原样保留到每个生成规则 — 包括 `environment` 和 `env_group`、钩子 `pre_exec` / `on_success` / `on_failure`、`retries` / `retry_delay`、暂存（`staging_mode`、`pipe`）、`tags`、`benchmark`、`log`、`report`、`group`、`priority`、`target`、`optional`、`required`、`depends_on`、`extends`、`temporary`、`scratch`、`singleton`、`temp_output`、`protected_output`、`input_function`、`envvars`、`checkpoint` / `checkpoint_manifest`、`params`、资源简写和 `resources`、`resource_hint`、`rule_metadata`、`cache_key`、`interpreter`、`format_hint`、`checksum`、`script` 和 `types`。

生成规则仅替换以下字段：

| 字段 | Map 规则 | Combine 规则 |
|---|---|---|
| `name` | `{rule}_{value}` | `{rule}_combine` |
| `input` | 替换拆分变量后的作者 `input`（其他占位符保持字面量） | 所有块输出 |
| `output` | 作者输出引用拆分变量时替换该变量；否则使用逐块路径 `.oxo-flow/chunks/{by}/{value}.<ext>` | 作者输出 |
| `shell` | 替换拆分变量后的 `transform.map` | `transform.combine.shell`（或生成的聚合命令） |
| `cleanup_chunks` | `false` | `transform.cleanup` |
| `transform` | 清空 | 清空 |
| `scatter`、`output_pattern` | 清空 — 两者均无法进入 transform 分支（`scatter` 优先占据分支，`output_pattern` 为验证期排除项） | 清空 |

`expand_inputs` 会保留，并在每个生成规则上独立物化；展开后的字面量追加到转换后的输入之后。

### `transform.map` / `transform.combine.shell` 中的占位符绑定 {#placeholder-binding-in-transformmap-transformcombineshell}

transform 各阶段使用与规则自身 `shell` 相同的逐实例绑定，但有两个由 transform 算子保留的占位符：

- **拆分变量。**在 `transform.map` 中，裸 `{split_var}` 是算子的逐块值，并在扇出**之后**替换 —
  **不会**仅因它而激活（该表仍可通过 `{values.<split_var>}` 引用）。这确保外层扇出实例的每个块使用自己的拆分值。
- **合并块。**在 `transform.combine.shell` 中，裸 `{chunks}` 是生成的块输出列表（绝非 values 引用）；显式 `{values.chunks}` 会绑定该名称的表或扇出名（若存在）。

其他所有绑定均与 `shell` 完全相同：

- 任一阶段引用的 `[[values]]` 表 — 包括*仅*在该阶段引用的表 — 与在 `input`/`output`/`shell` 中引用一样驱动 values 扇出。裸 `{lane}` 和命名空间 `{values.lane}` 均在生成的 map 与 combine 命令中渲染该值。
- 当 transform 规则自身扇出（`[[sample_groups]]`、`[[pairs]]` 或 `[[values]]` 表）时，扇出过程在 transform 算子生成 map/combine 规则前将逐实例组合固化到作者阶段文本中，生成规则也携带该组合，因此绑定名称在本地和集群路径均可解析。
- `{values.<name>}` 是扇出绑定的命名空间形式，不仅限于 `[[values]]` 表：配对/组元数据列（如 `metadata = { lane = "L1" }` 的 `{values.lane}`）、`sample`/`group`、`input_groups` 键，以及真实使用方上发现的 `output_pattern` 通配符，均可通过它解析。
- **scatter 变量仅绑定裸 `{variable}` 形式。**scatter 过程只展开通配符占位符，因此 `{values.<scatter_variable>}` 为 E024，而裸 `{scatter_variable}` 有效。
- `envvars` 值、字符串参数值和 `benchmark` 路径绝不接受 values 命名空间展开（执行器在这些表面只展开裸通配符键），因此即使声明的表或扇出绑定在命令表面提供同名值，这些表面上的 `{values.<name>}` 仍为 E024。
- 既不匹配声明的 `[[values]]` 表也不匹配扇出绑定的裸 `{name}` 保持字面量：它与合法 shell 花括号程序（如 `awk '{print $1}'`）无法区分，因此不存在宽泛的 shell 花括号扫描器。
- 只有当**没有任何来源**能提供 `{values.<name>}` 时，它才是 `validate`/`lint` 中的错误 [E024](../reference/glossary.md#diagnostic-codes)，也是 `run`/`dry-run` 计划时门控错误：无声明的 `[[values]]` 表，无规则的扇出绑定（元数据列、`sample`/`group`、`input_groups` 键、真实使用方上发现的生产者通配符），且尚未由生成的实例组合绑定。`validate --as-include` 跳过此 E024：片段可引用宿主工作流声明的表或绑定。

完整契约由 `config::transform_semantics_tests` 固定（`crates/oxo-flow-core/src/config/transform_semantics_tests.rs`）：测试工厂填充每个 `Rule` 字段，断言辅助函数解构结构体时不使用 rest 模式，因此向 `Rule` 添加字段会使该测试套件在编译时失败，直至新字段被覆盖。

---

## 多行字符串 {#multi-line-strings}

多行 shell 命令使用三引号：

```toml
shell = """
mkdir -p results
bwa mem -t {threads} ref.fa {input} | \
  samtools sort -@ {threads} -o {output}
"""
```

!!! warning "`\"\"\"` 块内的反斜杠是 TOML 转义序列"

    `"""…"""` 是 TOML *basic* 字符串：`\n`、`\t`、`\\` 等转义序列会在 shell 看到文本**之前**解码。由此有两个后果：

    - 上方的 `\` 行续接之所以有效，是因为 TOML 将反斜杠-换行折叠为空。但若嵌入的 heredoc 或正则表达式需要*字面* `\n`，就会失效 — shell 收到的是真实换行。
    - 对于含字面反斜杠的脚本（嵌入的 `python3 <<'EOF'` heredoc、`sed 's/\t/,/g'` 等），请使用三*单*引号的**多行字面字符串** — TOML 会逐字节原样传递其内容：

      ```toml
      shell = '''
      python3 - <<'PYEOF'
      print("a\nb")   # literal backslash-n reaches python intact
      PYEOF
      '''
      ```

---

## 完整示例 {#complete-example}

最小三规则骨架 — 可复制改造的最小完整流水线形态：

```toml
[workflow]
name = "ngs-pipeline"
version = "2.0.0"
description = "Complete NGS analysis pipeline"
author = "Shixiang Wang <w_shixiang@163.com>"

[config]
reference = "/data/ref/hg38.fa"
known_sites = "/data/ref/known_sites.vcf.gz"
results = "results"

[defaults]
threads = 4
memory = "8G"
environment = { conda = "envs/base.yaml" }

[report]
format = ["html"]

[[rules]]
name = "fastqc"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["{config.results}/qc/{sample}_R1_fastqc.html"]
shell = "fastqc {input} -o {config.results}/qc/ -t {threads}"

[[rules]]
name = "trim"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = [
    "{config.results}/trimmed/{sample}_R1.fastq.gz",
    "{config.results}/trimmed/{sample}_R2.fastq.gz"
]
environment = { docker = "biocontainers/fastp:0.23.4" }
shell = "fastp --in1 {input[0]} --in2 {input[1]} --out1 {output[0]} --out2 {output[1]} --thread {threads}"

[[rules]]
name = "align"
input = [
    "{config.results}/trimmed/{sample}_R1.fastq.gz",
    "{config.results}/trimmed/{sample}_R2.fastq.gz"
]
output = ["{config.results}/aligned/{sample}.bam"]
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem -t {threads} -R '@RG\\tID:{sample}\\tSM:{sample}' {config.reference} {input[0]} {input[1]} | samtools sort -o {output}"

[rules.resources]
threads = 16
memory = "32G"
```

---

## JSON Schema {#json-schema}

oxo-flow 为 `.oxoflow` 格式提供 JSON Schema。可在 CI/CD 流水线中用于自动验证，也可在 VS Code 或 IntelliJ 等 IDE 中用于实时自动补全和错误检查。

### 获取 Schema {#getting-the-schema}

可直接从 CLI 输出 Schema：

```bash
oxo-flow schema > oxoflow.schema.json
```

### IDE 配置（VS Code） {#ide-configuration-vs-code}

在 VS Code 中启用验证，请将以下内容加入 `settings.json`：

```json
"yaml.schemas": {
    "https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json": "*.oxoflow"
}
```

（注意：虽然 `.oxoflow` 是 TOML，但许多 VS Code 扩展可将 JSON Schema 应用于多种格式。）

---

## 检查点重入 {#checkpoint-re-entry}

`checkpoint = true` 规则在运行时发现新值（Snakemake 风格的检查点重入）：完成后，引擎读取其 `checkpoint_manifest` — 即规则自身编写的 TOML 文件 — 并用新值重新展开工作流。每一轮仍是静态计划，因此预演保持确定性，恢复也能重建相同计划。

```toml
[[rules]]
name = "discover"
output = ["discover.toml"]
shell = "python discover.py > discover.toml"
checkpoint = true
checkpoint_manifest = "discover.toml"
```

清单声明新的通配符值 — 同一轮中的新样本和/或新实验-对照配对：

```toml
[reentry]
group = "batch"            # optional; defaults to the workflow's first sample group
sample = ["S4", "S5"]      # appended (dedup) to that group
pairs = [                  # optional; appended (dedup by pair_id) to [[pairs]]
  { pair_id = "CASE_007", tumor = "T7", normal = "N7", tumor_type = "tumor" },
]
```

配对条目镜像 `[[pairs]]` 字段：`pair_id`（必填）、`experiment`（必填，别名 `tumor`）、`control`（别名 `normal`）、`experiment_type`（别名 `tumor_type`）和可选 `metadata` 表。`tumor_type` 与 `metadata` 均可选。

语义：

- 成功后，引擎合并样本和配对，然后重新展开**规则模板**；新实例（如 `analyze_batch_S4`、`call_CASE_007`）在同一运行中执行。现有实例不受影响。
- 检查点记录每次重入（`reentries` 数组：轮次、规则、组、样本、配对）。`resume` **重放**检查点规则仍为最新的记录 — 计划可一致重建。若检查点规则失效（输入/配置变化），其贡献会**撤销**（样本和配对），直至重新运行并重新记录。
- 配对身份由 `pair_id` 确定：已有 ID 内容相同则为空操作；内容不同则为错误（E015）— 静默替换会破坏已运行的配对输出。同一样本出现在多个配对中并非歧义：配对实例由 `pair_id` 键控，因此每对都是独立实例。
- 发现的 `pair_id` 若其实例名与现有实例冲突（如样本组实例 `analyze_CASE_007`），则为错误（E016）。
- 空清单（`sample = []`、无 `pairs`）是合法的空操作。清单缺失或无法解析会以明确错误**使检查点规则失败**，其依赖项不运行。
- 边界：检查点规则自身绝不重新展开（不得含 `{sample}`/`{group}`/`{pair_id}`/`{experiment}` — 验证错误 E014），重入最多 32 轮 — 持续发现值而超出此上限的规则属于工作流缺陷，而非引擎功能。诊断 E013（以警告严重性发出 — `checkpoint = true` 早于清单字段）会标记未声明 `checkpoint_manifest` 的检查点规则。
- `dry-run` 预览会重放已记录的重入（预览展示与运行相同的静态计划），并将检查点规则标记为可能的重入点；`--json` 包含 `reentry` 部分。
- 检查点重入仅支持本地执行器：集群路由入口
  （`run --profile`、真实/`--dry-run` 的 `cluster submit`，以及 profile 路由到集群时的 `dry-run --profile`）会拒绝可运行规则声明 `checkpoint = true` 的计划，并给出共享的可操作错误消息（issue #1659）。

## 运行时发现的输出（`output_pattern`） {#runtime-discovered-outputs-output_pattern}

`output_pattern` 规则通过**文件系统模式**声明输出，而非固定 `output` 列表：规则完成后，引擎扫描工作目录中匹配模式的文件，凡输入引用该模式通配符的下游规则，均按每个发现值实例化一次。这是重入的“轻量检查点”变体 — 发现值来自文件系统，而非规则编写的清单（因此适用于事先不知道文件数量的规则，例如区间 scatter 或感知 contig 的变异检测）。

```toml
[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "for i in 1 2 3; do echo $i > results/chunks/$i.txt; done"

[[rules]]
name = "collect"                       # deferred: no {i} instances at plan time
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "cat {input} > {output}"
```

`split` 生成 `results/chunks/1.txt`、`results/chunks/2.txt`、`results/chunks/3.txt`；引擎在运行时实例化 `collect_1`、`collect_2`、`collect_3` 并插入计划，因此运行以三个合并文件结束。新通配符可与现有样本通配符结合 — 按 `{sample}` 扇出的生产者按样本实例贡献其域，使用方按并集实例化。

语义：

- `output_pattern` 与 `output`、`transform` 和 `input_groups` 互斥（验证错误）。模式至少需要一个通配符 — 固定模式永远无法枚举域。
- 模式中的 `{config.x}` 在扫描前从工作流配置解析；发现文件为字面量，因此精确匹配的边推导照常工作。
- 模式中的 `[[values]]` 通配符**不是新值** — 它是计划时绑定维度。生产者按每个值扇出，并将模式按实例固化，同时在 DAG 生产者侧注册该模式（使逐值使用方物化的输入精确匹配自己的生产者实例）；若模式通配符全部以这种方式绑定，则完全跳过运行时扫描 — 静态实例即构成域。混合模式（`results/{assembler}/{chunk}.txt`）可组合：values 维度按实例固化，新通配符仍在运行时发现，延迟使用方按带两种绑定的并集实例化。
- 计划时：引用新通配符的使用方域为空，
  实例化**零个**实例，整体延迟。与生产者模式共享的通配符随发现绑定；使用方自身引用的 `[[values]]` 表在实例化时投影为额外笛卡尔维度，采用与静态扇出相同的计划时语义 — 过滤 `wildcard_constraints` 并求值逐实例 `when` 门控，因此被门控关闭的组合绝不成为实例。声明在生产者**之前**的使用方合法，但会收到警告
  (`output_pattern consumer declared BEFORE its producer; the fan-out still
  resolves, but declare the producer first for stable run attribution`).
  一条规则引用两个生产者的新通配符是错误；同时作为新通配符使用方和生产者的链式规则受支持。
- 运行时：生产者**实例**完成时，引擎扫描其模式，并将发现值并入生产者模板的域。生产者**所有**实例完成后，延迟使用方实例化（每个域值 × 自身 values 绑定一个实例，确定命名为 `consumer_<own values>_<values>`，并将 `expand_inputs` 模式物化为具体输入），新实例向前插入剩余计划 — 前向安全性来自完成顺序，而非 DAG 拓扑，与检查点重入相同。
- 与 `resume` 的交互：发现的域会持久化（先持久化，再扇出）。`resume` 重放持久化域，且仅当**每个**生产者实例均已完成时才实例化延迟使用方；若失败实例仍需重跑，其使用方保持等待，由实时运行阶段从最终域并集实例化 — 最终使用方集合等于所有逐实例发现的并集，绝非部分切片。
- 生产者成功后零发现会**明确告警**：发出警告，
  使用方仍未实例化（后续生产者实例仍可能贡献）。生产者**失败**时使用方保持未实例化，失败摘要将其归因 — 结构化失败条目显示 `not instantiated — output_pattern producer 'X' failed`，在本地和集群运行中均列于“Failed rules:”之下 — 绝非静默零匹配。生产者自身的 `output_pattern` 发现扫描失败属于规则失败：必需规则使发现实例失败（携带扫描错误的合成失败记录），且在无 `--keep-going` 时取消运行中的兄弟规则；有 `--keep-going` 时兄弟规则和独立规则继续执行。
- 检查点持久化发现的域（`output_pattern_domains`），因此 `resume` 重新实例化使用方，**无需重新运行生产者**；重新实例化幂等（相同名称、相同计划）。
- 集群路径对等（`oxo-flow run --profile`）：相同运行时发现通过后端驱动程序运行。生产者实例在调度器完成时，驱动程序扫描其模式，并将发现的使用方实例合并到实时计划，随后在同一集群运行中提交。零匹配警告、必需规则失败取消/`--keep-going` 语义及失败/跳过归因均与本地路径一致。由于发现的使用方实例在运行时实例化，计划时集群拒绝门控（预算、检查点重入、`localrule`、`scratch`、未绑定占位符、Kubernetes 镜像溯源）会在每个新合并实例提交前重新应用；违反会使运行在实例派发前失败。发现实例还会注册其结算时 `on_success` / `on_failure` hooks.

## `[cluster]` — 集群执行配置 {#cluster-cluster-execution-profile}

可选的 `[cluster]` 表声明调度器部署设置（也写入 `profiles/<NAME>.toml`，并与 `run --profile` / `dry-run --profile` 合并）。其键为 `account`、`backend`、`extra_args`、`environment_prefer`、`max_array_size`、`max_submitted`、`partition`、`placement`、`poll_interval`、`singularity_sifs`、`volume` 和 `walltime`。工作流级 profile 参考、驱动默认值回退和优先级规则位于[集群提交](../commands/cluster.md#cluster-submission-run-profile)；本节是可选的放置表的权威参考。

**指令字段验证（issue #1794）。** `partition`、`account` 和 `extra_args` 会被插值进调度器指令行（`#SBATCH`/`#PBS`/`#$`/`#BSUB`），因此会在工作流加载、profile 合并之后、`cluster submit` 之前，以及每个提交脚本渲染器中验证——换行或其他控制字符无法再向作业脚本正文注入任意行：

- `partition`（以及规则的 `resources.partition`）：普通分区/队列 token——非空，不含控制/ANSI 转义字符，不含空白或逗号，且不以 `-` 开头。同一验证器也检查 `[cluster.placement] partitions` 条目。
- `account`：单一 token——非空，不含控制/ANSI 转义字符，不含空白或逗号，且不以 `-` 开头。
- `extra_args` 条目：非空，不含控制字符（包括 `\n`、`\r` 和 `\x1b`），且每个条目必须以 `-` 开头；允许内部空格（`"-l ngpus=2:type=a100"`）。条目仍原样输出——拼写错误会按原样到达调度器，但无法突破指令行。

### `[cluster.placement]` — Opt-in HPC 放置（issue #1663） {#clusterplacement-opt-in-hpc-placement-issue-1663}

没有 `[cluster.placement]` 时，行为与之前版本逐字节相同：不运行探测，渲染脚本和提交 argv 不变，`run --profile` 按调度器自身的节点选择向规则/profile 分区提交。

有放置表时，每次提交前会探测调度器的归一化节点清单，并从操作者声明的池中选择一个 `(partition, node)` 再提交。它仅在文件型 HPC 调度器（`slurm`、`pbs`、`sge`、`lsf`）上支持；在 `kubernetes` 或云批处理后端上声明它会在计划期被拒绝（dry-run 报告 `CLUSTER_PLACEMENT` 阻断器；`run --profile` 和 `cluster submit` 在提交任何调度器作业前失败——`run --profile` 在提交主机完成 `[[references]]` 自动构建后的集群设置阶段验证，`cluster submit` 在渲染脚本前验证）。静态 `cluster submit` 渲染脚本时没有运行循环，因此它验证该表后失败关闭，而不是发出忽略策略的脚本——动态放置请使用 `run --profile`。

```toml
[cluster]
backend   = "slurm"
partition = "cpu"          # used when placement is off or falls back
account   = "lab"

[cluster.placement]
partitions = ["cpu", "gpu"]        # required; ordered pool
strategy   = "most-free"           # default "first-fit"
match      = ["memory", "cpus", "gpu"]  # default: all three
probe      = "auto"                # or scontrol | pbsnodes | qhost | bhosts
probe_timeout = "5s"               # default 5s; positive, ≤ 300s
respect_rule_partition = true      # default true
fallback   = "profile-partition"   # default; or "fail" | "scheduler"
```

| 键 | 类型 | 默认值 | 含义 |
|---|---|---|---|
| `partitions` | 字符串数组 | 必填 | 有序分区/队列池。必须非空且唯一；条目不能为空，不能包含空白、逗号、控制/ANSI 转义字符，也不能以 `-` 开头（调度器选项注入）。顺序是 `first-fit` 的池优先级，也是负载感知策略的最终池顺序决胜。 |
| `strategy` | 字符串 | `"first-fit"` | `first-fit` 按池顺序再按确定性的节点名顺序遍历。`most-free` 按空闲内存（MB）降序，然后空闲 CPU、空闲 GPU、池顺序和节点名，为合格节点排序。`least-allocated` 按已分配内存比例升序，然后 CPU 比例、GPU 比例、池顺序和节点名排序（精确有理数比较；未知比例排最差）。 |
| `match` | 字符串数组 | `["memory", "cpus", "gpu"]` | 必须适配候选节点的请求维度。`memory`、`cpus`、`gpu` 的非空子集；拒绝重复/未知值。某节点被检查的维度值未知时失败关闭（该节点不匹配）。请求 GPU 的规则只匹配已知有 GPU 的节点，即使 `gpu` 不在 `match` 中。 |
| `probe` | 字符串 | `"auto"` | `"auto"` 解析为后端的原生探测：`scontrol`（SLURM）、`pbsnodes`（PBS）、`qhost`（SGE）、`bhosts`（LSF）。显式值必须等于该原生名称；不匹配会连同预期名称一起被拒绝。 |
| `probe_timeout` | 字符串 | `"5s"` | 每次尝试的探测超时，时长格式（`5s`、`500ms`、`2m`）；必须为正且至多 300s。超时（包括准确报告的小数时长）、非零退出、输出格式错误和不完整快照各自重试一次（共两次尝试），然后采用配置的回退。终止性失败（两次尝试后）在本次运行内缓存 30s，使大规模就绪波次不会重复超时链；退避结束后会重试探测。成功探测不缓存。 |
| `respect_rule_partition` | 布尔 | `true` | 为 `true` 时，规则显式的 `resources.partition` 将候选池收窄到该单一分区（该分区必须在 `partitions` 中，否则无候选 → 回退/失败）。为 `false` 时，放置覆盖规则分区。 |
| `fallback` | 字符串 | `"profile-partition"` | 探测失败或无节点匹配时的行为。见下文[回退模式](#fallback-modes)。 |

`[cluster.placement]` 下的未知键会被 schema/键白名单拒绝（工作流文件中为 `E017`，profile 中为指明字段的 serde 错误）。无效值（空/重复/非法字符分区、未知 strategy、空/重复/未知 `match`、不匹配的 `probe`、错误的 `probe_timeout`、未知 `fallback`，或在非 HPC 后端上使用放置）是共享的计划期错误，适用于 `run --profile`、`cluster submit`（真实和 `--dry-run`）以及集群路由的 `dry-run --profile`（在 `blocked` 中报告为 `{"code": "CLUSTER_PLACEMENT", "kind": "cluster_plan_gate", "directive": "[cluster.placement]", "rules": [], "message": "…"}`）。

**请求与匹配规则。** 每元素请求为规则的 `effective_threads()` CPU、其声明内存（由共享内存语法解析，包括小数/字节后缀调度器形式）以及 `max(resources.gpu, resources.gpu_spec.count)` GPU。对于 `match` 中的每个维度：CPU 必须满足 `free ≥ requested`；声明内存必须满足 `free memory ≥ requested`；GPU 请求必须满足 `free GPUs ≥ requested`。`free = total − allocated`，其中本次运行尚未被调度器反映的在途预留会从空闲容量中扣除。高出基线并完全覆盖某预留的较新探测会将其记为已反映；较小的增量使预留保持完整计数，以维持行进中的分散（见下文在途核算）。被 `match` 排除的维度忽略；GPU 规则仍要求节点有 GPU。规则声明的内存无法解析时，该规则的放置失败关闭。

**可用节点状态**（不可用节点在匹配前跳过）：

| 调度器 | 可用 | 排除 |
|---|---|---|
| SLURM | 基本状态 `IDLE`、`MIXED` 或 `ALLOCATED`，可选仅带良性动态/云标志 `DYNAMIC`、`DYNAMIC_NORM`、`CLOUD`（如 `IDLE+DYNAMIC`、`MIXED+CLOUD`） | 任何其他基本状态及所有其他 `+flag`——`DRAIN`、`DRAINING`、`DOWN`、`FAIL`、`FAILING`、`NOT_RESPONDING`、`RESERVED`、`MAINT`/`MAINTENANCE`、`POWERED_DOWN`/`POWER_DOWN`、`PLANNED`、`PERFCTRS`、`REBOOT*`、`INVALID*` 等（如 `IDLE+DRAIN`、`IDLE+RESERVED`、`IDLE+MAINTENANCE+RESERVED`、`DOWN+NOT_RESPONDING`） |
| PBS/Torque | 仅由 `free`、`busy`、`mixed`、`job-exclusive`、`job-shared`、`job-sharing`、`time-shared` 组成的状态 token（逗号/空格分隔） | `down`、`offline`、`stale`、`unknown`、`state-unknown`、`provisioning` 及任何其他 token 或包含其中之一组合 |
| SGE | 具有数字 `NCPU`/`MEMTOT`/`MEMUSE` 的主机行；状态字段为空或 `-` 的队列行。qhost(1) 队列状态标志——`u` 未知、`a`/`A` 告警、`C` 日历挂起、`s`/`S` 挂起/从属、`d`/`D` 禁用、`E` 错误、`c` 歧义、`o` 孤立、`P` 被抢占，或其组合——将该队列排除出成员关系（其已用槽位仍计入主机 CPU 分配）；主机上其他队列保持可用 | 显示 `-` 的主机行（不可达）；携带任何状态标志的队列 |
| LSF | `bhosts` 状态 `ok` | `closed`、`unavail`、`unreachable` 及所有其他状态 |

**快照完整性。** 一次探测是调度器的完整视图：每个已配置池分区必须至少报告一个节点（无论是否可用）。输出格式错误、非零退出、超时或缺少某个池分区的快照都是探测失败——绝不产生部分选择。报告缺失、空或 `(null)` 的 `Partitions` 的 SLURM 节点不属于任何池，会被跳过而不是使探测失败；它不计入任何池分区。`HOSTS` 成员关系未解析（主机组或未知主机）的 LSF 队列会在每个节点的 `unresolved_partitions` 中记录：它绝不会被路由，但也不会让其他可用队列看起来像被截断的探测。如果探测成功但某分区所有节点不可用，则跳过该分区；如果没有任何分区产生匹配节点，则应用回退。

**在途核算与数组。** 驱动器跟踪本次运行自身已提交但尚未终止的放置（节点、分区、每元素请求 × 剩余数组元素数量），在选择时从节点容量中扣除尚未被反映的部分，因此一波派发会分散到多个节点，同时新快照中的分配不会被重复计数（每个节点、每个维度的分配基线在预留时捕获）。仅当新快照的观测分配高出基线并覆盖整个预留时（`observed >= baseline + reservation`），才将该预留记为已反映；较小的增量使整个预留保持计数。这是保守的：当预留只有部分被反映（或外部部分分配低于预留大小时）可能过度扣除。残余近似：在没有逐作业调度器查询时，至少与待处理预留一样大的外部分配无法与该预留自身的已反映分配区分，并可能将其计入——残余少扣。驱动器也会在作业结算时释放预留。普通作业预留会在作业达到终止状态（或在提交前失败）时释放。一个调度器数组块只取一个放置决策（所有元素共享所选分区/节点）；资源按元素检查，预留覆盖每个元素，其剩余元素引用计数在每个元素结算时仅释放该元素份额——预留仅在最后一个元素结算（或块提交失败）后释放。数组元素不会分散到不同节点。

### 回退模式 {#fallback-modes}

- `profile-partition`（默认）——既有优先级：规则 `resources.partition`，否则 profile `partition`，无节点固定。使用渲染脚本自身的分区指令（无 CLI 覆盖）。发出 `PLACEMENT_FALLBACK` 警告事件并记录 `source = "fallback:profile-partition"`。
- `fail`——失败关闭，给出指明规则和原因的可操作错误；不提交任何作业。
- `scheduler`——让调度器在规则的有效池（已配置池；当 `respect_rule_partition = true` 且该分区在池中时收窄到 `resources.partition`）中使用其原生多分区/队列请求选择，无节点固定：SLURM `--partition=p1,p2`、SGE `-q p1,p2`、LSF `-q "p1 p2"`。PBS 每次提交只接受一个队列目标，因此 `fallback = "scheduler"` 在计划期对 PBS 拒绝。这依赖调度器对多分区请求的支持；具有分区范围账户关联的站点可能拒绝它们（issue #1663 中描述的 Slurm 23.11 失败模式），此时请选择 `profile-partition` 或 `fail`。

**优先级与提交覆盖。** 策略成功选择后，引擎选择分区/节点，并使用应用在脚本路径之前的调度器原生 CLI 覆盖提交：SLURM `--partition=<p> [--nodelist=<n>]`；PBS Pro/OpenPBS `-q <p> -l` 加完整脚本资源列表（`nodes=1:ppn=…`/mem/gpu/walltime/其他 `-l` 标记）及 `host=<n>`；TORQUE `-q <p> -l` 加完整脚本资源列表，其中 `nodes=<n>:ppn=<threads>` 替换脚本 `nodes=` 标记并保留脚本的其他资源（变体从探测快照检测）；SGE `-q <p> [-l h=<n>]`；LSF `-q <p> [-m <n>]`。因为命令行 `qsub -l` 会替换脚本的整个 `#PBS -l` 列表，PBS/TORQUE 覆盖会重复渲染脚本的完整资源列表（threads/ppn、内存、gpu、walltime 以及任何脚本级 `extra_args` 资源），因此节点固定绝不会丢弃这些请求。放置的 CLI 覆盖标志在提交命令行上传入，调度器会在脚本内指令（包括 `extra_args`）之后应用它们，因此所选分区/节点固定优先于脚本级指令，即使 `extra_args` 固定了分区或节点列表。`extra_args` 仍保留在渲染脚本中追加在最后（无 CLI 覆盖时的历史行为）。规则/profile 分区指令按作者原样留在脚本中；放置关闭时（或在 `profile-partition` 回退中）不传递覆盖标志，脚本与之前版本逐字节相同。

**可观测性。** 每次放置提交在 `status.json`、`events.jsonl`（`SUBMITTED`、`WAITING`、终止事件和 `PLACEMENT_FALLBACK`）、`cluster status`（JSON `placement` 字段和人类可读表）以及检查点 `rule_runs.<rule>.placement` 记录中记录 `{partition, node, source, strategy?, fallback_reason?}`（无节点固定时 `node = "scheduler"`）。提交错误追加 `chosen placement: partition '<p>', node '<n>'`（或 `(node chosen by scheduler)`）。仅配置了放置策略的运行会记录决策并查询待处理原因：启用放置的 `WAITING` 事件在可用时包含调度器待处理原因（SLURM 上 `squeue %r` 的 `Resources`、`Priority`、`Dependency` 等；PBS 上 `qstat -f` 的 `comment`），不支持的场景降级为已等待时间；放置关闭时不发出待处理原因调度器查询，`WAITING` 逐字节保持历史文本 `pending for Ns`。

**Dry-run。** 集群路由的 `dry-run --profile` 默认不探测，打印有效策略和合格池（人类可读及 JSON `placement.policy` / `eligible_pool`）。`oxo-flow dry-run <workflow> --profile <NAME> --resolve-placement` 执行一次显式只读探测（受 `probe_timeout` 限制），为每条计划规则打印预期的分区/节点选择**近似预览**（JSON `placement.resolved[]`）。它按数组分组签名（模板、指令签名、依赖集）静态分批规则，上限为 `min(max_array_size, max_submitted)`，并在一次性状态中核算每个静态块的元素预留。它不模拟驱动器的每轮配额、运行时 `when` 门禁、结算时机或跨规则在途竞争，因此实际运行可能以不同方式拆分块，或将后续规则放置到不同节点。它绝不提交或修改调度器状态。

**后端限制（已记录，失败关闭）。** 当内存记账报告正分配时，SLURM 空闲内存为 `RealMemory − max(AllocMem, AllocTRES mem)`；在 `AllocMem=0` 且 `AllocTRES` 无 `mem` 的 `CR_CPU` 集群上，改用节点的 `FreeMem`（两者皆无的已分配节点保持未知，而不是声称全部内存空闲）。SLURM `Gres` GPU 条目会剥离 `(...)` 后缀（如 `gpu:quadro:4(S:0-1)`），带类型的 `gres/gpu:<model>` TRES 键会求和。PBS/TORQUE 解析同时接受 PBS Pro（`resources_available.*` / `resources_assigned.*`）和 TORQUE（`np`、`gpus`/`gres`、含 kb 单位 `totmem`/`availmem` 的复合 `status` 以及 `jobs` 列表）；探测未暴露的任何分配保持未知，其 `match` 维度失败关闭。TORQUE `jobs` 接受 `slot/jobid`（支持 `0-2/job` 等范围）、`jobid/slot`（如 `110298.hpc-head01/0, 110298.hpc-head01/1`）和独立 `jobid`（如 `113.torque-devtest-01`）：带槽位条目计为范围展开后唯一 `(jobid, slot)` 对的数量。独立 job ID 不暴露 CPU 数量（它们可能占用整个插槽），因此分配保持未知，CPU 匹配失败关闭——分配未知的 `job-exclusive` 节点绝不符合 CPU 规则——除非有文档记录的 NUMA 字段 `available_cores`/`available_threads` 提供空闲容量（此时 `allocated = np − available`，上限截断为 `np`）。格式错误的 job token 也保持未知，而不是编造容量。只要已知容量足够，忙碌节点保持可用。SGE 请求 `qhost -q -F -st`（Altair/Univa）获取总量/可用资源值，在拒绝 `-st` 的旧版 SGE 上回退到普通 `qhost -q -F`；仅可用量 GPU 值记录为已观测空闲容量，总量/分配未知（因此 `least-allocated` 将 GPU 比例视为未知而非 0%），绝不编造分配。GPU 值按浮点解析且仅在为整数时接受（误差在 1e-6 内）：`2.000000` 可用，而 `0.5` 之类小数值保持未知并使 GPU 匹配失败关闭，而不是四舍五入。其他站点特定 GPU complex 名（如 `cuda`）同样保持未知。LSF 从 `bhosts -gpu` 尽力而为读取 GPU 容量（否则 `lshosts` RESOURCES `ngpus=` 给出总量但分配未知），并将 `NJOBS`（上限为 `MAX`）视为已占用槽位——它可能排除仍有空闲槽位的节点，但绝不选择超额分配的节点。PBS 与 LSF 队列成员关系是显式的：没有 `queue` 属性的 PBS/TORQUE 节点可参与每个池分区（未关联节点接受任何队列），而 LSF 读取 `bqueues -l <partition>` 的 `HOSTS` 列表，`HOSTS` 缺失时拒绝猜测。LSF 的 `HOSTS: all`、`allremote` 和 `alllocal` 展开为探测到的集群清单中的所有主机（适配器没有本地/远程拓扑映射）；`HOSTS: none`、`monkey_ib+10` 之类主机组或未知主机名将该队列标记为未解析/空（绝不路由），而其他队列保持可用；冒号前有空格的 `KEY : value` 节终止 `HOSTS`。探测超时使用有界回收/输出宽限杀死探测的整个进程组，待处理原因查询使用相同的有限进程组运行器。

## `[webhook]` — 工作流级通知 {#webhook-workflow-level-notifications}

在运行开始和结束时，将 `workflow_started` / `workflow_completed` / `workflow_failed` 事件发送到 HTTP 端点 — 即 `on_complete` / `on_error` shell 钩子的传输层对应物。

```toml
[webhook]
url = "https://hooks.example.com/oxo"
# method = "POST"                  # POST (default) | PUT | GET
# events = ["workflow_completed", "workflow_failed"]  # default: workflow_completed
# headers = { Authorization = "Bearer …" }
# secret = "…HMAC key…"            # X-OxoFlow-Signature header (HMAC-SHA256)
# signature_scheme = "hmac-sha256"
# timeout_secs = 30
# max_retries = 3
```

| 字段 | 类型 | 默认值 | 描述 |
|---|---|---|---|
| `url` | String | —（必填） | Webhook 端点 URL |
| `method` | String | `POST` | HTTP 方法（`POST`/`PUT`/`GET`） |
| `events` | String 数组 | `["workflow_completed"]` | 触发的事件：`workflow_started`、`workflow_completed`、`workflow_failed`，以及规则级 `rule_completed`/`rule_failed`（每个已调度规则终态一个载荷） |
| `headers` | Table | `{}` | 自定义请求头 |
| `secret` | String | — | `X-OxoFlow-Signature` 头的 HMAC 密钥 |
| `signature_scheme` | String | `hmac-sha256` | `hmac-sha256`（RFC 2104）或旧版 `sha256-keyed` |
| `timeout_secs` | Integer | `30` | 每请求超时 |
| `max_retries` | Integer | `3` | 指数退避重试次数 |

载荷为 JSON：`{event, workflow_name, timestamp, data, version}`，其中 `data` 携带运行计数（`succeeded`、`failed`、`skipped`），失败时还包含 `error` 摘要。通知为**尽力而为** — 端点不可达或报错会记录警告，绝不会改变运行状态或其退出码。

## `[engine]` — 运行时磁盘压力防护 {#engine-runtime-disk-pressure-guard}

可选运行时引擎策略：磁盘监控、临时存储路由、硬件放置、受保护数据漂移检测、就绪规则调度顺序和工作流锁强制执行。没有此节时，引擎绝不会在运行中测量剩余空间，行为保持不变。

```toml
[engine]
min_free_disk = "50G"        # required to enable: abort/park floor
# reclaim_free_disk = "100G" # optional: reclaim trigger; defaults to min_free_disk
# tmp_dir = "/data/scratch"  # optional: global scratch dir injected as TMPDIR into every rule
# protected_data_trees = ["raw/"]  # optional: drift-detection baselines for vendor data
# numa_aware = true          # optional: discover NUMA topology at run start (also implied by rule-level numa_pin/numa_node)
# staging_mode = "stream"    # optional: global remote-input staging mode (rule-level / [defaults] override this)
# tier0_ram_scratch = "/dev/shm"        # optional: RAM/tmpfs scratch tier
# tier1_nvme_scratch = "/mnt/nvme/scratch"  # optional: local NVMe/SSD scratch tier
# tier2_shared_scratch = "/lustre/scratch"  # optional: shared cluster FS scratch tier
# dispatch_order = "sample"   # optional: per-sample ready-rule tie-break; default "rule"
# locked = true               # optional: verify oxo-flow.lock before every run (see commands/lock)
# content_aware_cutoff = true # optional: skip downstream rules whose inputs came out unchanged (see reference/dag-engine)
```

| 字段 | 类型 | 默认值 | 描述 |
|---|---|---|---|
| `min_free_disk` | String | — | 工作目录剩余磁盘空间下限。裸数字表示 MiB。大小接受 `T`/`G`/`M`/`K` 后缀（二进制单位：`1G` = 1024 MiB）。注意 `"50GB"` **无效** — 单位必须是单个字母 |
| `reclaim_free_disk` | String | `min_free_disk` | 回收触发阈值；必须 ≥ `min_free_disk`（否则验证错误） |
| `tmp_dir` | String | — | 全局临时目录。以 `TMPDIR`/`TMP`/`TEMP` 注入每条规则 shell，以及规则级（`pre_exec`、`on_success`、`on_failure`）和工作流级（`on_complete`、`on_error`）钩子，使将缓存写入系统临时目录的工具（比对器、变异检测器、组装器）改写至有足够空间的卷。相对路径基于工作流文件目录解析；目录在运行开始时按需创建。环境变量 `OXO_FLOW_TMPDIR` 可按调用覆盖此值（无需编辑工作流即可重定向临时流量） |
| `strict_placeholders` | Boolean | `true` | 执行时占位符门控。渲染命令仍含引擎占位符（`{sample}`、`{meta.<column>}`、`{config.<key>}`、`{input…}`、`{output…}`）时，规则在 **shell 启动前**失败，否则 shell 会收到字面花括号标记。迁移期间设为 `false` 可恢复历史仅警告行为；环境变量 `OXO_FLOW_STRICT_PLACEHOLDERS=0` 可按调用覆盖。门控适用于所有类别，包括 `singleton` 规则上的 `{meta.*}`（单行元数据表在门控前解析）。Shell `${...}` 参数展开绝不视为占位符。引擎保留标记若在所在表面永远无法替换，还会在 `validate`/`lint` 中构成静态 **E024** 错误，并在 `run`/`dry-run` 中成为计划时门控：无 `log =` 时的 `{log}`/`{log[0]}`，N > 0 的 `{log[N]}`（仅渲染 `{log}`/`{log[0]}`），无内存时的 `{memory}`，以及 transform combine shell 之外的 `{chunks}`。扫描镜像执行时门控实际检查的表面 — shell、脚本路径、钩子、`log`/`benchmark`、transform map/combine shell — 并额外覆盖 `envvars` 值、经 `{params.<key>}` 插值的字符串参数、经 `{input}`/`{input[i]}`/`{input.<key>}` 插值的输入模式及输出路径；与保留标记同名的扇出通配符（scatter 变量、`[[sample_groups]]` 元数据列、`[[pairs]]` 键、`[[values]]` 表、sample/pairs 模式捕获）会绑定它并抑制 E024 — 但仅当规则扇出的**每个**组合都绑定它时成立：仅在部分 `[[sample_groups]]`/`[[pairs]]` 条目上声明的元数据列，对缺少它的实例不豁免（豁免跟随实际物化的组合，包括逐规则 `when` 过滤）。此开关放宽命令/envvars/参数/输入发现的计划时门控；**输出路径中的裸保留标记是无条件的**（输出路径门控无论开关如何都拒绝），因此这些情况下计划门控失败关闭 |
| `protected_data_trees` | String 数组 | — | 内容不得在引擎背后变化的工作目录相对数据树，例如 `["raw/", "reference/"]`。条目必须是工作目录相对路径：绝对路径或包含 `..` 分量会被验证拒绝（配置错误并指明违规条目）；通过符号链接解析到工作目录之外的树会被漂移检测器跳过并给出警告。首次观察时在检查点记录基线清单（每个文件的大小 + mtime + sha256，文件 ≤ 64 MiB）；之后每次 plan/dry-run/run 都会比较该树，文件变化、删除或新增时打印醒目的 `PROTECTED TREE DRIFT:` 部分。除非传入 `--allow-protected-drift`，否则 `run` **拒绝执行**。尚不存在的数据树仅在填充内容后接纳（填充不算漂移）。这是检测表面，而非访问控制：带外写入会被发现，但不会被阻止 |
| `numa_aware` | Bool | `false` | 在运行开始时发现硬件 NUMA 拓扑，并启用逐规则 `numactl` 包装。任一规则设置 `numa_pin` 或 `numa_node` 时自动隐含 — 参见 [NUMA 固定](#numa-pinning) |
| `staging_mode` | String | `"eager"` | 远程存储输入（S3/GCS）进入规则 shell 方式的全局默认值。`eager` 在规则运行前将完整对象下载到本地临时存储；`stream`（别名 `stream_fifo`/`fifo`）通过 FIFO 按需流式读取，不缓冲到磁盘；`passthrough`（别名 `pass_through`）保留原始 URI，供具备原生云 I/O 的工具使用。也可逐规则或在 `[defaults]` 中设置；解析顺序为规则 ← `[defaults]` ← `[engine]`。参见[远程暂存与上传](cloud-storage.md#remote-staging-and-upload) |
| `tier0_ram_scratch` | String | — | 第 0 层临时存储根：RAM 盘或 tmpfs（如 `/dev/shm`）— 延迟最低，容量受限。仅用于小临时存储请求（参见[临时存储层级阶梯](#scratch-tier-ladder)） |
| `tier1_nvme_scratch` | String | — | 第 1 层临时存储根：本地 NVMe/SSD（如 `/mnt/nvme/scratch`）— 高 IOPS，中等容量 |
| `tier2_shared_scratch` | String | — | 第 2 层临时存储根：共享集群文件系统（Lustre / GPFS / BeeGFS / NFS）— 容量最大，与其他节点共享 |
| `dispatch_order` | String | `"rule"` | 有效优先级相同（声明的 `priority` 加老化计数）时就绪规则调度的平局决胜。`"rule"`：按实例名排序 — 历史行为。`"sample"`：先按实例的扇出绑定（sample / group / pair / `[[values]]` 值），再按规则在工作流文件中的声明顺序。参见[调度顺序](#dispatch-order) |
| `locked` | Boolean | `false` | 工作流锁强制执行。`true` 使此工作流的**每次**运行在任何规则执行前验证 `oxo-flow.lock`，并在锁缺失、过期或格式错误时失败关闭（`LOCK-001`–`LOCK-008`）。这是持久形式；`run --locked` 是显式的逐调用形式，且优先。未设置/`false` 时不读取锁，行为不变。强制执行读取工作流旁的 `oxo-flow.lock`，因此执行暂存副本的 web/排队/远程集群运行必须将锁一并暂存（web：以 `oxo-flow.lock` 为键的 `include_files` 条目），否则以 `LOCK-001` 失败关闭。参见 [lock](../commands/lock.md) |
| `content_aware_cutoff` | Boolean | `false` | 本地 `run` 的内容感知提前截断。上游规则重新运行并写出逐字节相同的输出时，仅因该上游才要运行的下游规则会作为最新跳过（`inputs unchanged, outputs up-to-date`），而非重新执行——但仅当每个输入和输出都有仍然匹配的记录内容哈希、规则指纹未变，且跳过并非由规则自身的定义、配置、`when` 结果或 `--from-rule` 引起。`--rerun` 绕过截断；被中断以及被 `--verify-outputs` 失效的规则（及其已完成下游）总是重新执行；提交到集群的运行（`run --profile`）忽略该键。`dry-run` 只标注可能的截断（`may be skipped if the output of X stays the same`；JSON `may_skip_if_unchanged`）。参见[内容感知截断](./dag-engine.md#content-aware-cutoff) |

### 工作流锁 {#workflow-lock}

`locked = true` 是提交到工作流的可复现性锁：当工作流字节、元数据契约、`[config]` 快照、include 图或任何规则的环境身份与 `oxo-flow.lock` 不同时，运行拒绝启动。请在添加该键**之后**生成锁 — 键本身属于锁固定的工作流字节：

```bash
oxo-flow lock my_pipeline.oxoflow          # writes oxo-flow.lock beside it
git add my_pipeline.oxoflow oxo-flow.lock
```

锁是声明输入的证据，而非逐字节可复现性：它记录本地运行时能够**离线**解析的内容（绝不拉取镜像或求解软件包），无法解析的摘要记录为显式 `unresolved` 哨兵。`unresolved` 永远不相等 — 甚至与自身也不相等 — 因此携带该值的锁会以 `LOCK-006` 使 `lock --check` 失败，直至解析成功。`system` 环境记录 `unavailable`，它只与 `unavailable` 相等。文档格式、漂移码和退出码见 [lock](../commands/lock.md)。

### 调度顺序 {#dispatch-order}

`dispatch_order` 只决定有效优先级相同的就绪规则之间的*平局决胜* — 两种模式下 `priority` 仍是主键，总工作量、依赖顺序和资源上限均不变。

默认 `"rule"` 下实例按名称排序。由于展开名称为 `<rule>_<group>_<sample>`，同一规则的所有实例被归在一起，因此逐样本 fan-out/fan-in 工作流按全局阶段序列运行：所有样本的生产者，然后所有样本的使用方，依此类推。

使用 `"sample"` 时，实例按展开所依据的扇出绑定（sample、group、pair 或 `[[values]]` 值）排序，再按规则在文件中的声明顺序排序。在有效优先级相同的规则中，一个样本的所有就绪阶段都先于下一个样本调度，从而保持各样本阶段相邻，避免每条规则一个完整全局阶段。优先级老化仍然生效：等待一轮的已就绪但未提交生产者获得 +1，可以先于另一个样本新就绪的使用方运行，因此逐样本排空是尽力而为，而非保证。

```toml
[engine]
dispatch_order = "sample"
```

完整菱形示例（`align ∥ qc → merge`）见[集群运行：调度公平性](../how-to/run-on-cluster.md#scheduling-fairness)。默认 `"rule"` 保持既有运行为字节一致。

### 响应阶梯 {#response-ladder}

每次测量（运行开始、循环头部，以及运行驻留或调度批次之间每 60 秒）都会对工作目录的剩余空间分类并响应：

| 级别 | 条件 | 响应 |
|---|---|---|
| Normal | `free ≥ reclaim` | 正常运行 |
| Reclaim | `min ≤ free < reclaim` | 回收已完成规则的**临时**输出（检查点记录墓碑并解除链接）以腾出空间；运行继续 |
| Hold | `free < min` | 暂停新规则调度（运行中规则继续）；若无运行中规则且无可回收内容，运行驻留并每 60 秒重新测量 |
| Abort | Hold 持续约 2 个连续驻留轮次（约 2 分钟） | 运行记录检查点状态，并以磁盘压力消息失败 |

Hold 期间若有规则运行中，运行中规则会完成（其输出可能触发 Reclaim），但在剩余空间恢复至下限以上前不会启动新规则。

每次 Hold 进入时还会发出结构化执行事件（`{"event":"dispatch_held","reason":"disk_pressure","free_mb":…,
"threshold_mb":…,"in_flight":…}`），每个驻留宽限轮次一次；持续期间每次测量 tick 还作为心跳发送 — 因此 JSON 监控器可区分磁盘停滞的运行与卡死的运行。

中止消息说明恢复方式：手动释放空间（删除中间文件或运行 `oxo-flow clean`），然后从检查点执行 `oxo-flow resume` — 或降低 `min_free_disk`。

注意：

- 测量失败开放：若无法对工作目录执行 stat，引擎记录警告并继续，而非中止。
- 非 Unix 平台上监控器不活动（设置 `[engine]` 阈值时启动会打印警告）。
- 若运行启动时已低于 `min_free_disk`，会在执行前打印警告（不拒绝启动；由 Hold/Abort 阶梯接管）。高于卷**总**容量的阈值永远无法满足，会被明确指出 — 但仍为警告，因为相同的配置阈值是测试中模拟满盘的文档化方式。`dry-run` 在其基础目录（消息中命名）打印相同的可行性预检，不改变退出码。
- 驻留/中止窗口可通过环境调节：`OXO_FLOW_DISK_TICK_SECS`（驻留时测量间隔秒数，默认 60）和 `OXO_FLOW_DISK_HOLD_ROUNDS`（中止前宽限驻留轮数，默认 2）。未设置、无效或 `0` 值均回退到默认值，因此拼写错误绝不会禁用中止。
- 剩余空间通过工作目录文件系统（statvfs）测量，属于卷级：阈值作用于整个卷，而非每目录配额。若工具在工作目录外写入大量临时数据，监控器无法看到，除非将 `tmp_dir`（见下文）指向同一卷且工具遵循 `TMPDIR`。
- `tmp_dir` 路由作用于 shell 环境层：覆盖每条规则 shell 及其中任何遵循 `TMPDIR`/`TMP`/`TEMP` 的工具。硬编码临时路径的工具会忽略它 — 对这些工具请设置其自身参数。规则级钩子（`pre_exec`、`on_success`、`on_failure`）和工作流级 `on_complete`/`on_error` 钩子获得相同注入。容器后端（docker/singularity）默认看不到主机环境变量；请将镜像的临时目录设置指向挂载路径，或等待显式 `-e` 透传支持。集群提交（带 `[cluster]` 的 `run --profile`）也遵循它：每个作业脚本在规则命令前将 `TMPDIR`/`TMP`/`TEMP` 导出到解析后的目录（该目录必须存在于节点共享文件系统 — 参见[集群提交](../commands/run.md#cluster-submission)）。`OXO_FLOW_TMPDIR` 覆盖值原样使用：必须已经是绝对路径，`~` 和 `..` 不展开，相对值锚定到进程工作目录 — 不同于锚定到工作流文件目录的配置值。
- **规则 shell 在清空后的环境中运行。**每条规则 shell、`pre_exec` 钩子、规则级 `on_success`/`on_failure` 钩子，以及工作流级 `on_complete`/`on_error` 钩子，都从空环境加固定白名单开始 — 绝不继承引擎的环境变量。白名单为 `PATH`、`HOME`、`LANG`、所有 `LC_*` 变量、规则自身声明的 `envvars`（最后应用，因此优先）以及来自 `tmp_dir` 的 `TMPDIR`/`TMP`/`TEMP` 三元组。这关闭了凭据泄漏通道：未声明环境的规则原本可以直接从进程环境读取引擎 API 密钥和云令牌。确实需要环境变量的工作流可通过 `OXO_FLOW_ENV_PASSTHROUGH`（逗号分隔名称，如 `OXO_FLOW_ENV_PASSTHROUGH=SLURM_JOB_ID,USER`）按调用选择性恢复；这是主机/调用关注点，而非可移植工作流属性，因此刻意采用环境变量而非 `[engine]` 键。未列出的名称保持隐藏。引擎工具命令（conda/pixi/venv 环境设置、拆除和 `env_verify`）通过不同路径启动，并保留环境变量。
- **HPC 作业脚本应用相同白名单。**`oxo-flow cluster submit` 用显式 `env -i` 前缀包装规则命令 — 以及数组派发行 — 仅接纳白名单名称、操作者的 `OXO_FLOW_ENV_PASSTHROUGH` 列表，以及（对于通过本地容器运行时运行的规则，与本地启动路径完全相同）`CONTAINER_DAEMON_ENV_VARS` 中的精确容器守护进程名称，因此 SLURM/PBS/SGE/LSF 作业不会通过调度器默认导出的行为（`--export=ALL`、`-V`、`-env`）继承提交 shell 的环境。命令在 `bash -c` 下运行（脚本自身的 shebang），与本地执行器优先 bash 的选择一致。参见[运行命令参考](../commands/run.md#hpc-cluster-submissions)。本地 `docker`/`singularity` 派发在同一清空后的规则 shell *内部*运行（由相同白名单覆盖，仅加上上述窄守护进程变量列表）。云派发（Kubernetes、AWS Batch、GCP Batch）绝不转发提交主机的任何环境 — 参见[环境规范](#environment-specification)。
- *运行中*扇出生产者（带逐实例值的 `output_pattern`）的回收仅在有完整实例归属时触发：将 `checkpoint.output_pattern_domains` 记录的实例组合展开为具体路径，每个组合必须可解析，且每个使用方（结构化检测 — 模式生产者不注册 DAG 边）都必须在删除前完成。若任何实例组合无法归属（缺少域、组合不可解析），则跳过**整条**规则，并给出每规则一次警告 — 绝不写入部分墓碑。运行后扫描无论如何都会覆盖它们（见下文）。
- 仅回收规则声明的路径（其 `output` 条目/匹配的 `output_pattern` 实例）；命令未声明而写入的伴随文件绝不触碰。请显式声明索引伴随文件（例如 `genome.fa` 规则同时声明 `genome.fa.fai`），以便回收 + 清理跟踪它们。
- 配置 `[engine]` 阈值时，成功路径的 `temporary` 扫描受与运行中回收相同的回收下限门控：若运行结束时工作目录剩余空间处于/高于 `reclaim_free_disk`，临时输出会**保留**（单行 ℹ 注记给出两个数值），使下次运行跳过已完成生产者，而非重新物化。仅当运行结束于下限以下（或任何无 `[engine]` 节的运行，匹配历史无条件行为）才执行扫描。若剩余空间无法测量（非 Unix），以预防方式保留输出。

### 临时存储层级阶梯 {#what-gets-reclaimed}

声明 `scratch = true` 的规则在临时目录中运行；引擎按配置的层级阶梯选择该目录，其中剩余空间充足且性能最高的层级优先：

1. **Tier 0**（`tier0_ram_scratch`）— 内存盘/tmpfs。仅当规则的 `resources.disk` 请求较小（≤ 2 GiB）时才考虑，避免大型任务耗尽 tmpfs。
2. **Tier 1**（`tier1_nvme_scratch`）— 本地 NVMe/SSD。
3. **Tier 2**（`tier2_shared_scratch`）— 共享集群文件系统。

选择前会探测每个层级根目录的剩余容量；无法探测的层级（目录不存在、statfs 错误）会**被跳过并发出警告**，绝不会把大型任务送到未经验证、近乎写满的磁盘。所需容量取自规则的 `resources.disk` 值（未设置时为 1 GiB）。若没有层级满足条件，临时目录会照旧回退到 `<workdir>/.oxo-flow/scratch/`；未配置任何层级时，阶梯不生效。规则完成后，输出会移回其声明路径。

临时存储机制仅适用于本地执行器：所有集群路由入口（`run --profile`、`cluster submit` 及其 `--dry-run`，以及路由到集群的 `dry-run --profile`）都会在计划时**拒绝可运行规则声明 `scratch = true` 的工作流**，使用共享错误消息并按排序逐项指出违规规则（包括展开后/应用默认值后的实例）；`cluster submit` 和集群路由的 `dry-run --profile` 还会检查从已计划生产者按模板名可达的延迟 `output_pattern` 使用方模板，`run --profile` 则会在提交前重新检查运行时发现的实例。这样可避免固定文件名输出在并发实例间发生冲突，而不是让作业静默地在共享工作目录运行。移除该指令，或让这些规则改走本地路径（issue #1659）。

### 回收内容 {#scratch-tier-ladder}

仅当**所有**以下条件成立时，回收才针对已完成规则的输出：规则标记为 `temporary = true`，不是叶规则（有依赖项），每个依赖项均已完成**且其自身声明输出仍存在于磁盘** — 输出缺失的已完成规则会重新执行，需要输入留在原位，因此在它下面回收会破坏重跑（回收与恢复的竞态）；路径不能是 `protected_output`，且文件必须存在于磁盘。被回收规则在 `checkpoint.json` 中获得墓碑 — 与成功路径的 `temporary` 清理机制相同 — 因此后续需要输出的运行会先重新生成它们（惰性向上级联）。参见[清理行为](#cleanup-behavior)。

---

## `[resource_groups]` — 共享资源池 {#resource_groups-shared-resource-pools}

```toml
[resource_groups.db_conn]
max = 4
wait = "queue"

[resource_groups.api]
max = 2
```

跨规则共享的命名容量池。规则通过 `[rules.resources]` 的 `groups` 使用资源池（参见[资源（扩展）](#resources-extended)）：`groups = {db_conn = 1}` 在规则运行期间预留 `db_conn` 池的一个槽位。槽位在规则完成时释放，因此资源池可限制对限流外部资源（API、数据库连接）的并发访问。

| 字段 | 类型 | 必填 | 默认值 | 描述 |
|---|---|---|---|---|
| `max` | Integer | 是 | — | 池容量 — 所有规则可并发持有槽位的最大数量 |
| `wait` | String | 否 | `"queue"` | 池满时的等待策略 — `"queue"` 或 `"fail"`。`"queue"` 在 FIFO 等待循环中阻塞规则直至槽位释放（见下文）；`"fail"` 不等待，立即以 `ResourceGroupBusy` 使规则失败。其他值均为解析错误 |

运行时语义：

- 需求超过声明容量（或引用未声明组）的规则立即以 `ResourceGroupExhausted` **硬失败** — 永远无法满足，因此不尝试等待。
- 池已满但需求不超过声明最大值时，由 `wait` 策略决定：`"queue"`（默认）**等待** — 池的等待队列严格 FIFO（就绪列表优先级老化决定哪些规则首先获得名额，任何规则都不能插队到队首之前），因此不可能饥饿；`"fail"` 则立即以 `ResourceGroupBusy` **硬失败**，并指出组、请求和当前空闲槽位数。参见 [DAG 引擎 →“规则打印 Running 但从不启动进程”](./dag-engine.md#rules-print-running-but-never-spawn-a-process) 获取完整公平性契约和不可见等待诊断。

---

## `[[reference_db]]` — 跟踪参考数据库版本 {#reference_db-tracked-reference-database-versions}

```toml
[[reference_db]]
name = "GRCh38"
version = "p14"
source = "https://ftp.ncbi.nlm.nih.gov/genomes/all/GCA/000/001/405/GCA_000001405.15_GRCh38/GCA_000001405.15_GRCh38_genomic.fna.gz"
checksum = "sha256:abc123"
accessed_date = "2026-01-15"
```

声明工作流依赖的外部参考数据库的精确版本。条目记录在运行的软件版本报告中（`name`、`version`、`checksum`），使运行可对照其消费的参考数据进行审计。

条目声明 `checksum` 且本地 `source` 路径存在于磁盘时，`oxo-flow test --deep` 会验证文件实际哈希是否等于该值（深度检查代码 `D006`；不匹配为警告）。算法取自存在的 `algo:` 前缀 — 支持 `sha256`（裸十六进制摘要的默认值）和 `md5` — 因此陈旧校验和会表现为发现，而非静默的可复现性失败。无 `checksum`、`source` 为 URL 或文件不在本地的条目不报告任何内容（绝不误报失败）；参见[测试命令参考](../commands/test.md)。

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `name` | String | 是 | 数据库标识符（例如 `"GRCh38"`、`"dbSNP"`） |
| `version` | String | 否 | 数据库发布/版本标签（例如 `"p14"`、`"b156"`） |
| `source` | String | 否 | 数据库下载 URL 或来源 |
| `checksum` | String | 否 | 下载产物的校验和（例如 `"sha256:abc123"`） |
| `accessed_date` | String | 否 | 下载/访问数据库的日期 |

每个数据库重复 `[[reference_db]]` 头。仅 `name` 也可接受 — 溯源重要时请声明其他字段。

---

## `[citation]` — 引用元数据 {#citation-citation-metadata}

```toml
[citation]
doi = "10.1234/test"
url = "https://github.com/example/test"
title = "My Workflow Paper"
authors = [
  { family_names = "Doe", given_names = "Jane", orcid = "https://orcid.org/0000-0002-1825-0097" },
  "Alice",
]
repository_code = "https://github.com/example/test"
version = "1.0.0"
date_released = "2026-01-15"
license = "MIT"
keywords = ["bioinformatics", "pipeline"]
abstract = "A short summary of the workflow."
type = "software"
```

描述工作流本身应如何引用的可选溯源元数据。所有字段均可选；条目可在格式化和验证中往返，但不参与运行执行。

| 字段 | 类型 | 必填 | 描述 |
|---|---|---|---|
| `abstract` | String | 否 | 工作流简短摘要（CFF `abstract`） |
| `authors` | String 或作者表数组 | 否 | 纯字符串作者名，或结构化表（`family_names`、`given_names`、`name`、`orcid`、`affiliation`、`email`） |
| `date_released` | String | 否 | 发布日期，ISO 8601（CFF `date-released`） |
| `doi` | String | 否 | 关联出版物 DOI |
| `keywords` | String 数组 | 否 | 描述工作流的关键词（CFF `keywords`） |
| `license` | String | 否 | 许可证标识符或表达式（CFF `license`） |
| `repository_code` | String | 否 | 源码仓库 URL（CFF `repository-code`） |
| `title` | String | 否 | 工作流或论文标题 |
| `type` | String | 否 | 作品类型（CFF `type`），例如 `"software"` |
| `url` | String | 否 | 源码仓库或落地页 URL |
| `version` | String | 否 | 软件版本（CFF `version`） |

纯字符串作者在格式化中原样保留。结构化作者表镜像 CFF 作者字段：`family_names`、`given_names`、`name`（用于组织/实体）、`orcid`、`affiliation` 和 `email` — 均可选。

### 与 `CITATION.cff` 相互转换 {#converting-to-and-from-citationcff}

`[citation]` 表可与 Citation File Format（CFF 1.2.0）相互转换。此功能仅覆盖 `[citation]` — 不包含 `[[references]]` 条目。

- 将工作流引用导出为 `CITATION.cff`：
  `oxo-flow export workflow.oxoflow -f cff -o CITATION.cff`（别名格式 `citation-cff`）。导出要求 `[citation]` 含 `title` 和至少一位作者；`cff-version` 始终为 `1.2.0`，`message` 默认为
  `"If you use this workflow, please cite it as below."`，`type` 默认为 `"software"`。纯字符串作者按启发式拆分（`"Family, Given"` 或 `"Given Family"`）为 `family-names`/`given-names`；结构化作者逐字段映射。
- 使用以下命令将 `CITATION.cff` 导入新的最小工作流
  `oxo-flow import CITATION.cff`（从文件名、`.cff` 扩展名或 `cff-version:` 内容自动识别；`--from cff` 或 `--from citation-cff` 强制指定），或通过 `--into workflow.oxoflow` 合并到现有工作流（其他表保留）。缺失或非 1.2.0 的 `cff-version` 会被明确拒绝，空白作者条目亦然。导入的作者字段、可选字符串和关键词会去除首尾空白；空白可选值变为未设置，空白关键词被丢弃，因此导入的工作流始终能干净地重新导出。未映射的 CFF 字段（未知顶层或作者字段）和自定义 `message` 会被丢弃并警告（stderr，或 `--json` 中带 `accepted: false` 的 `warnings`）；导出始终使用默认 `message`。参见 [import](../commands/import.md) 和 [export](../commands/export.md)。

## `[ai]` — AI 助手设置 {#ai-ai-companion-settings}

```toml
[ai]
enabled = true              # one-line activation: all AI commands auto-detect
auto_fix = "ask"            # recovery write mode: "ask" (default) | "always" | "never"
provider = "deepseek"       # applied to the CLI runtime (see the AI CLI reference)
model = "deepseek-v4-flash"
max_retries = 5             # agent-loop round budget: integer 0-100 (E027 otherwise)
temperature = 0.2           # sampling temperature: finite number 0.0-2.0 (E027 otherwise)
skills = ["my-skill"]       # activate user-defined skills (see Custom Skills)
team_profile = "compact"    # template --ai generation profile: "compact" | "full"
```

可选 AI 助手配置。设置 `enabled = true` 后，AI 功能无需 CLI 标志即可激活 — 包括规则失败时 `run` 启动的错误恢复循环（见 [AI 错误恢复](../commands/run.md#ai-error-recovery-ai-recover)）。对于 `provider` 和 `model`，工作流节优先于环境和全局配置文件（项目 `.oxo-flow/ai.toml` 位于两者之间，`OXO_FLOW_AI_PROVIDER=disabled` 仍是硬性固定）。完整 provider/model/skills 参考及精确优先级表见 [AI CLI 参考](ai-cli.md#provider-and-model-precedence)。

`max_retries` 是所有 AI 界面的代理循环轮数预算（默认 10），必须是 0 到 100 之间的整数——其他值在解析时被拒绝为 [E027](../reference/glossary.md#diagnostic-codes)。解析后的预算为 `0` 时，CLI 将其钳制为一轮，因此代理仍至少发起一次提供商调用。`temperature` 是应用于已配置提供商请求的采样温度，必须是 0 到 2 之间的有限数字——其他值在解析时被拒绝为 [E027](../reference/glossary.md#diagnostic-codes)。设置时，Claude 和 OpenAI 兼容后端（含 `openai-responses`）以 `temperature` 发送，Ollama 以 `options.temperature` 发送；未设置时采用提供商默认值。`template --ai` 的 Full profile 会在两个有界契约/审阅辅助调用中将其覆盖为 `0.2`（生成本身仍使用配置值）。在 Web 服务器中，平台配置文件的 `[ai] temperature` 会随保存的 AI 配置持久化，并在设置保存和 DB 恢复（无 temperature 列）时保留；从平台文件中移除该键（或整个 `[ai]` 段）会把持久化值重置为提供方默认值。源自 Web 的重配置只持久化 CLI 配置文件 `~/.oxo-flow/ai_config.json` 的采样 `temperature` 字段，绝不写入或清空其 `provider`、`api_url`、`model` 或 `api_key`（issue #1785）；仅含温度字段创建的配置文件 `provider` 为空，读回时视为“无已保存提供商层级”。`skills` 激活从 `~/.oxo-flow/skills` 和 `<project>/.oxo-flow/skills` 发现的指定用户定义技能（见[自定义技能](./custom-skills.md)）。

`auto_fix` 控制恢复路径可对 AI 提议的工作流补丁执行何种操作：`ask`（文档默认值）在交互终端提示 y/N，在无界面环境拒绝执行；`always` 自动应用安全修复；`never` 仅报告。任何模式下，模型自身的安全判定和完整工作流验证仍决定是否写入 — 未授权或被拒绝的修复绝不触碰文件。

当修复实际应用时（已验证修复循环），引擎使用更新后的工作流对失败规则执行一次有界的验证重跑（`run <workflow> --resume-failed --no-ai-recover`；成功规则保持跳过），输出稳定的 `REPAIR_APPLIED` / `REPAIR_RERUN_SUCCEEDED` / `REPAIR_RERUN_FAILED` / `REPAIR_RERUN_SKIPPED` 契约行，并将结果记录在检查点的 `repair_record` 中：

| 字段 | 类型 | 描述 |
|---|---|---|
| `applied` | Bool | 修复已写入工作流文件 |
| `session_id` | String | 产生修复的 AI 诊断会话（链接归档会话和修复前快照） |
| `rerun_attempted` | Bool | 已尝试验证重跑（防护/启动失败时保持 `false`） |
| `rerun_succeeded` | Bool | 重跑完成工作流（退出码 0） |
| `detail` | String | 跳过原因或重跑退出码 |
| `timestamp` | String | 最后记录更新的 RFC3339 时间 |

完成工作流的重跑退出 0（运行成功结束，并设置 `--json` 的 `repair` 对象）；失败重跑保持普通失败路径。重跑携带 `--no-ai-recover`，因此绝不会启动另一轮修复 — 每次运行调用最多一次验证重跑。

## 参见 {#see-also}

- [创建工作流](../how-to/create-workflow.md) — 实用编写指南
- [DAG 引擎](./dag-engine.md) — 依赖解析方式
- [环境系统](./environment-system.md) — 环境规范细节
