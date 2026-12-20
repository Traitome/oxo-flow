# oxo-flow import {#oxo-flow-import}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/import/)

> **要迁移整条流水线？从这里开始：** [从 Nextflow 或 Snakemake 迁移](../how-to/migrate-from-nextflow-snakemake.md) 会带你走完决策树、门禁序列和保真度检查清单。本页是命令参考。

将 Nextflow DSL2 或 Snakemake 的**受支持的确定性子集**转译为原生 `.oxoflow` 工作流；或将 `CITATION.cff` 文件导入工作流的 `[citation]` 表。

## 用法 {#usage}

```
oxo-flow import [OPTIONS] <SOURCE>
```

## 描述 {#description}

`oxo-flow import` 会将 process/rule 定义、资源指令、环境、字面量 I/O 模式和 shell 主体提取到 `.oxoflow` 中。它是**确定性转译器，而非解释器**：它与源引擎没有语义对等性。文档化子集之外的每个构造都是硬错误，并会指出该构造（解析级错误会携带源行号）。导入器绝不会凭空生成路径、丢弃语义指令，或写出它无法转译的工作流。

在返回之前，生成的 TOML 会由引擎解析并进行静态校验（`WorkflowConfig::parse` + `validate_format`）。如果生成器产生了无法运行的工作流，导入会失败，并且不会写出任何输出文件。

### CITATION.cff {#citationcff}

`oxo-flow import CITATION.cff` 从 Citation File Format 文件（CFF 1.2.0）导入 `[citation]` 表。未提供 `--into` 时，它会生成一个最小工作流（`[workflow]` 名称/版本加上 `[citation]`）；提供 `--into workflow.oxoflow` 时，它会在源 TOML 中**原地**更新顶层 `[citation]` 表：注释、格式、`[[include]]` 指令以及所有其他表均保持不变。现有的 `[citation]` 表会被替换（绝不会重复）；如果工作流没有该表，则新增一个。由于源文件是直接编辑而非重新加载，include 模块绝不会被内联，加载时解析的数据（例如 `pairs_file` 或 `sample_pattern` 发现项）也绝不会被具体化。`--from citation-cff` 可作为 `--from cff` 的别名接受。`[[references]]` 不会从 CFF 填充。缺失或非 1.2.0 的 `cff-version` 会被拒绝，并给出明确错误。参见[引用元数据](../reference/workflow-format.md#citation--citation-metadata)。

导入的 CFF 值会被规范化，以便生成的工作流始终可以重新导出：作者字段和可选字符串（`doi`、`url`、`repository-code`、`version`、`date-released`、`license`、`abstract`、`type`）会被去除首尾空白，空白的可选值会变为未设置，空白的 `keywords` 条目会被丢弃。空白的普通作者，或所有字段均为空白的结构化作者，会被拒绝并给出明确错误。

未在 `[citation]` 中表示的 CFF 字段不会被存储。未知的顶层字段（例如 `identifiers` 或 `preferred-citation`）、未知的结构化作者字段（例如 `alias` 或 `post-code`），以及自定义的 `message`，都会在人类可读路径中向 stderr 输出警告，并在 `warnings` 中生成一条条目，该条目位于 `--json` 中（因此 `accepted` 为 `false`）；之后导出时会使用默认的 CFF `message`，并省略未映射的字段。

## 翻译内容 {#what-is-translated}

### Nextflow DSL2 {#nextflow-dsl2}

| 构造 | 行为 |
|---|---|
| `process NAME { … }` | 每个 process 对应一条规则（名称转为小写） |
| `cpus` / `memory` / `time` | `resources.threads` / `resources.memory` / `resources.time_limit`；无法解析或动态的值会报错 |
| `disk` / `queue` | `resources.disk` / `resources.partition` |
| `scratch true` | `scratch = true` |
| `maxRetries N` | `retries = N` |
| `errorStrategy 'terminate'` / `'retry'` | 接受；`ignore` / `finish` 会报错 |
| `conda` / `container` | `environment`（仅限字面量规格；动态值会报错） |
| `module` | `environment.modules`（HPC 模块） |
| `env NAME, "value"` / `env 'NAME=value'` | `envvars` |
| `tag` | 忽略（仅外观） |
| `label` / `publishDir` | 警告：来自 `nextflow.config` 的资源设置和输出发布不会被导入 |
| `when: task.ext.when == null \|\| task.ext.when` | 接受并给出警告（该规则无条件运行）；任何其他 `when` 都会报错 |
| `stub:` | 忽略并给出警告（仅用于测试的主体） |
| `input: path/file` 通道 | 字面量模式或工作流提供的变量；`val`/`tuple val` 元数据会被忽略 |
| `output: path/file` | 声明上的**每个**路径表达式，包括元组成员；`emit:` 标签会保留 |
| `script:` / `shell:` | 双引号、三引号和单引号主体 |
| `$task.cpus` | `{threads}` |
| `$task.ext.args` / `def args = task.ext.args ?: ''` | `{config.ext_args}`，并生成 `[config] ext_args = ""` |
| `$task.ext.prefix` / `def prefix = task.ext.prefix ?: "${meta.id}"` / `${meta.id}` | `{sample}` |
| 声明的输入变量（`$reads`、`${reads}`） | 按声明位置对应 `{input}` / `{input[N]}` |
| `versions.yml` 输出 | 跳过（引擎会单独记录版本） |
| 工作流连接 | 调用、管道、通道变量、上游输出和上游 emit 形式（见下表） |

**硬错误（不写出输出）：**

- `include` / `includeConfig`（不会跟踪 include 图；请拼接文件或逐个导入模块）。
- 动态的 `cpus`/`memory`/`time`/`container`/`conda`、`errorStrategy
  'ignore'|'finish'`、`maxForks`、`cache`、`storeDir`、`beforeScript`、`afterScript`、`resourceLimits`、`machineType`、`accelerator`、`clusterOptions`、`penv`、`exec:`，以及未知的 process 指令。
- `stdin` 和 `env(...)` 输入。
- 裸输出 glob（`path("*.bam")`）：生成的文件名未知，猜测会错误转译流水线。请使用以输入为锚点的表达式（`${reads}.bam`、`${meta.id}.bam`）或具体文件名。
- 带索引的输入引用（`${reads[0]}`、`$reads[0]`）：oxo-flow 暴露的是整个输入，而不是按文件进行元组索引。请拆分通道或手动移植。
- 未解析的插值（`${params.x}`、未知的 `meta.*`、除 args/prefix 之外的 `task.ext.*`、脚本中的 `Channel.*`、项目/运行时路径）。
- 引用已声明输入变量的单引号脚本：Nextflow 不会对单引号字符串进行插值，因此映射该变量会改变命令。
- 扇入和混合输出：通配符输入未出现在规则的**任何**输出中（例如 `expand("quant/{sample}.sf", …)` 供给常量 `results/report.txt`，或将 `rules.<name>.output` 输入到常量输出），或通配符扇出，其输出集合混合了通配符路径和常量路径（例如 `out/{sample}.bam` 加上 `reports/summary.txt`）。每个实例都会写入该常量输出，而没有匹配输出的通配符输入没有扇出来源。请使用引擎的 `expand_inputs` 扇入构造（工作流格式参考），或手动移植该规则。
- 声明了 `path` 输入但从未在 `workflow {}` 块中调用的 process（输入来源未知）。
- 在工作流块中被调用多次的 process。
- 包含多个 `*` 或字符类的输入 glob，以及多输出 `PROC.out` 选择中未使用 `.out.<emit>` 的情况。

### Snakemake {#snakemake}

| 构造 | 行为 |
|---|---|
| `rule NAME:` | 每个 rule 块对应一条规则；重复名称会报错 |
| `input:` / `output:` | 带引号的字面量模式；当规则输出携带相同通配符时进行扇出 `expand("pattern/{wildcard}", …)`；`rules.<name>.output`（仅限单输出规则） |
| `temp(…)` / `protected(…)` / `ancient(…)` | `temporary` + `temp_output`、`protected_output`、`ancient` |
| `touch(…)` | 作为普通输出处理并给出警告（引擎会验证声明的输出存在） |
| `threads:` / `priority:` / `retries:` | 规则字段 |
| `resources: mem_mb, mem_gb, time/runtime, gpu, disk_mb` | `resources`（精确 MB；其他资源键会报错）。Snakemake `runtime`/`time` 是整数**秒**数（Python int 字面量：`120`、`+120`、`1_000`），因此会作为时长导入：`runtime=120` → `time_limit = "120s"`；非整数值（`-5`、`1.5`、`2h`）会报具名资源错误 |
| `conda:` / `container:` / `singularity:` / `envmodules:` | `environment`；container 优先于 conda（警告）；将 `envmodules` 与 conda/container 组合会报错 |
| `log:` / `benchmark:` | 规则 `log` / `benchmark` 字段；`{log}` / `{benchmark}` 占位符会被翻译 |
| `envvars:` | `envvars` — 仅限显式的 `NAME: <value>` 赋值；仅名称的 `envvars:` 是子集外错误（见下文） |
| `localrules:` / 全局 `wildcard_constraints:` | 规则标志 / `[wildcard_constraints]` |
| `shell:` | 单行和三引号主体 |
| `{input}` / `{input.name}` / `{output.name}` / `{wildcards.X}` / `{threads}` | 引擎占位符（按声明位置对应 `{input[N]}`） |
| `rule all`（仅目标 sink） | 丢弃并给出警告；没有命令的 oxo-flow 规则会被 `validate` 拒绝 |

**硬错误（不写出输出）：** `params:`、`run:`、`script:`、`notebook:`，逐规则的 `wildcard_constraints:`、`shadow:`、`group:`、`default_target:`、`handlers:`、`include:`、`subworkflow`、`module`、`use rule`、`configfile:`、`ruleorder:`、`onsuccess:`、`onerror:`、`directory(...)`，基于 lambda/config/params/checkpoints 的动态输入/输出，仅名称的 `envvars:`（裸名称是没有值的环境存在性断言；oxo-flow 没有逐规则的环境透传——请显式声明 `NAME: <value>`，或在 oxo-flow 侧的 `OXO_FLOW_ENV_PASSTHROUGH` 中列出该名称），转义的 `{{...}}` shell 字面量，这些字面量会折叠为引擎占位符 token（`{{input}}`、`{{params.x}}`、`{{log}}`、……）或导入工作流输入/输出模式所声明的通配符名称（`{{unit}}`，当模式包含 `{unit}` 时）——oxo-flow 没有花括号转义机制，因此无法保留该字面量），未知指令、未知资源键、重复规则名称、扇入/混合输出（通配符输入没有匹配的输出通配符，或通配符输入与每个实例都会覆盖的常量输出并存——请使用 `expand_inputs` 或手动移植），以及 `{params.*}` / `{resources.*}` / `{rule}` / `{checkpoints.*}` 占位符出现在 `shell:` 中。

对于扇出 `expand(pattern, key=[...])`，显式值列表**不会物化**：模式会被导入，但通配符域必须在运行前通过 `sample_pattern`、`[[sample_groups]]`、`[[pairs]]` 或 `[[values]]` 声明。

Snakemake `shell:` 主体是一个 Python 格式字符串，因此双花括号是转义，会在 shell 运行前折叠：`{{`/`}}` 会导入为字面量 `{`/`}`（例如 awk `BEGIN{{n=0}}` 变成 `BEGIN{n=0}`，`{{n++}}` 变成 `{n++}`），而单花括号 Snakemake 占位符仍会变成引擎占位符。`{{{input}}}` 会变成字面量 `{`、引擎 `{input}` 占位符和字面量 `}`，因为外层转义不构成一个 token。被转义的字面量如果确实折叠成引擎占位符 token（`{{input}}`、`{{output}}`、`{{params.x}}`、`{{config.k}}`、`{{values.v}}`、`{{meta.c}}`、`{{log}}`、`{{memory}}`、`{{chunks}}` 以及其他引擎可识别的形式）**或**折叠成所导入工作流的输入/输出模式声明的任何通配符名称（当某个模式包含 `{unit}` 时，`{{unit}}`；该检查是工作流范围且跨规则保守），则是**硬错误**：oxo-flow 没有花括号转义机制，因此引擎会在渲染时替换折叠后的文本（或无法通过严格占位符门禁），导入的工作流将不会运行源命令。重写 shell，使转义花括号不会拼出引擎占位符或已声明的通配符名称，或手动移植该规则。导入器无法识别的花括号文本（bash `${VAR}`、花括号展开、awk `{print $1}`）会原样通过，单个未匹配的 `}` 也是如此。

该检查的通配符部分只能看到导入模式声明的名称。导入**之后**手动引入的绑定名称——添加 `[[sample_groups]]` 元数据列、`[[values]]` 表，或在编辑后的模式中新增通配符——在导入时无法看到；如果此类名称与 shell 中折叠后的 `{{...}}` 字面量匹配，渲染器仍可能替换它。避免引入与导入 shell 中的字面花括号文本冲突的新绑定名称。

## Nextflow 连接形式 {#nextflow-wiring-forms}

导入器按进程声明输入通道的顺序，仅从以下形式解析进程的输入通道：

| 形式 | 示例 | 结果 |
|---|---|---|
| 调用，直接源 | `COUNT(Channel.fromPath("data/*.txt"))` | 输入 `data/{sample}.txt` + `sample_pattern` |
| 调用，通道变量 | `reads = Channel.fromPath("data/*.txt")` 然后 `COUNT(reads)` | 同上 |
| 管道，直接源 | `Channel.fromPath("data/*.txt") \| COUNT` | 同上 |
| 管道，通道变量 | `reads \| COUNT` | 同上 |
| 上游输出 | `ALIGN(TRIM.out)` | 输入 = TRIM 的单一输出模式；添加 `depends_on = ["trim"]` |
| 上游 emit | `ALIGN(TRIM.out.bam)` | 输入 = TRIM 的 `emit: bam` 输出模式；添加该边 |
| 上游输出管道 | `TRIM.out.bam \| ALIGN` | 与上方 `TRIM.out.bam` 相同 |

连接是按位置的：第 *i* 个参数供给进程声明的第 *i* 个 `path` 输入，且参数数量必须与声明数量匹配。任何其他连接表达式都会中止导入，并指出该构造。

## 导入之后 {#after-importing}

导入警告就是迁移检查清单。始终按顺序运行静态门禁：

```bash
oxo-flow validate pipeline.oxoflow
oxo-flow lint pipeline.oxoflow
oxo-flow dry-run pipeline.oxoflow
```

`validate` 检查工作流契约和 BioTypes，`lint` 报告最佳实践，`dry-run` 预览解析后的命令和缺失输入。它们都不会执行工具或证明科学等价性——完整检查清单见[从 Nextflow 或 Snakemake 迁移](../how-to/migrate-from-nextflow-snakemake.md)。

省略 `--from` 时，`oxo-flow import` 会自动检测源格式。名为 `CITATION.cff` 的文件、任何 `*.cff` 文件，或包含 `cff-version:` 行的内容会被视为 CFF；否则根据文件扩展名（Nextflow 为 `.nf`，Snakemake 为 `Snakefile` 或 `.smk`）或通过内容检查来检测格式。

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `<SOURCE>` | Nextflow（`.nf`）、Snakemake（`Snakefile`、`.smk`）或 `CITATION.cff` 源文件的路径 |
| `--from <FORMAT>` | 显式源格式：`nextflow`/`nf`、`snakemake`/`smk` 或 `cff`/`citation-cff`（省略时自动检测） |
| `--into <WORKFLOW>` | 在现有 `.oxoflow` 工作流中就地更新导入的 `[citation]` 表，保留所有其他内容（仅限 CFF 导入） |
| `-o, --output <OUTPUT>` | 输出 `.oxoflow` 文件（省略时打印到 stdout）。绝不覆盖现有文件 |
| `--json` | 在 stdout 上输出一个机器可读的 JSON 文档（见 [JSON 输出](#json-output)），而不是原始 TOML |

## 实测执行等价性（真实世界语料库） {#measured-execution-equivalence-real-world-corpus}

`scripts/import-execution-equivalence.sh` 会在相同的预置输入上运行每个受支持 fixture 的 SOURCE 引擎和 IMPORTED `.oxoflow` 工作流，并比较完整产物路径→SHA-256 映射（预置输入、工作流种子和引擎元数据除外）。当导入的工作流声明字面量输出时，每个输出也必须在两组中都存在；如果某个 fixture 的 `execution` 块固定了容器，则必须导入到同一容器（不区分 scheme）；否则该 fixture 为 SKIPPED。只有当**两组**都真正执行并产生产物时，fixture 才为 MATCHED；缺少运行时、缺少环境后端或非零退出都会以原因标记为 SKIPPED——绝不会是 MATCHED。两组都执行但未写入任何内容时，会给出明确的 NO_ARTIFACTS 判定。

截至 2026-11-27，有两个真实世界 fixture 在两组中均执行并匹配：

- 一个 nf-core `samtools/faidx` 模块（上游提交已在 fixture 中注明），以 Nextflow `-with-docker` 运行，对比导入版本；以及
- 一个社区 Snakemake 教程 `index_reference` 规则，使用 `--use-singularity` 运行，对比导入版本。

两组都使用了固定的 `htslib_samtools:1.25` 镜像，并生成了字节完全相同的 `.fai`（SHA-256 `696683592f087bb9aa2bf8cb2b9bd85df1b482c809c3770d86c9450d629d6cfe`）。对八个受支持 fixture 的实测统计为：已执行 2 / 已匹配 2 / 有漂移 0 / 已跳过 6；每个跳过都在报告中说明（缺少后端、一个非 DSL2 源、一个导入组没有预置 BAM），且没有任何跳过被计为匹配。见 [`import-execution-realworld-2026-11-27.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/import-execution-realworld-2026-11-27.md)。

```bash
# source vs imported on identical inputs (engine binaries must be on PATH)
scripts/import-execution-equivalence.sh --bin ./target/debug/oxo-flow
# falsifiable: exit non-zero only if an executed fixture drifted
scripts/import-execution-equivalence.sh --strict --bin ./target/debug/oxo-flow
# non-vacuity gate: exit 3 when NO fixture executed (all SKIPPED), so an
# all-skipped report cannot be mistaken for a pass
scripts/import-execution-equivalence.sh --require-executed --bin ./target/debug/oxo-flow
# both gates: runs must have happened AND no executed fixture may drift
scripts/import-execution-equivalence.sh --strict --require-executed --bin ./target/debug/oxo-flow
```

`--strict` 和 `--require-executed` 相互独立：`--strict` 仅在实际执行过的 fixture 出现**漂移**时失败（退出码 1）——在 `--strict` 下全部 SKIPPED 的运行仍以 0 退出。`--require-executed` 则在所有 fixture 都因缺少运行时或后端而被 SKIPPED 时，因报告**空泛**而失败（退出码 3）。同时通过两者要求确实发生了运行，*并且*没有任何漂移。默认仍为仅报告。使用 `--require-executed` 时，未生成完整报告的 harness（任何非 0、1 或 3 的运行器状态）会被暴露出来，而不是被仅报告模式吞掉；用法错误（包括缺少 `--bin` 值）以 2 退出。

## 示例 {#examples}

转译一个 Nextflow 流水线并打印到 stdout：

```bash
oxo-flow import main.nf
```

将 Snakemake 流水线转译到文件：

```bash
oxo-flow import Snakefile -o workflow.oxoflow
```

使用显式格式转译：

```bash
oxo-flow import custom_pipeline.txt --from nextflow -o pipeline.oxoflow
```

输出机器可读的翻译判定，而不是原始 TOML：

```bash
oxo-flow import Snakefile --json
```

将 `CITATION.cff` 导入现有工作流：

```bash
oxo-flow import CITATION.cff --into workflow.oxoflow -o updated.oxoflow
```

## JSON 输出 {#json-output}

`--json` 在 stdout 上输出一个描述翻译的 JSON 文档，因此 CI 和工具无需解析带颜色的 stderr 即可断言接受了什么、丢失了什么。带颜色的人类可读警告和原始 TOML 回显会被抑制——stdout 保持为单个 JSON 文档。退出码不变（翻译警告是报告，不是失败）。使用 `-o` 时，文件仍会写入，文档仍会输出。

| 字段 | 描述 |
|-------|-------------|
| `tool` | 始终为 `"oxo-flow import"` |
| `source` | 被转译的源路径 |
| `format` | 检测到或请求的源格式：`nextflow`、`snakemake` 或 `cff` |
| `accepted` | 未产生翻译警告时为 `true`；当某个源构造未被忠实映射时为 `false`（包括未映射的 CFF 字段或非默认的 CFF `message`） |
| `warnings` | 有序的 `{ "message": "..." }` 对象数组，每个翻译损失对应一个（当 `accepted` 为 `true` 时为空） |
| `toml` | 生成的 oxo-flow TOML 工作流 |

```json
{
  "tool": "oxo-flow import",
  "source": "Snakefile",
  "format": "snakemake",
  "accepted": false,
  "warnings": [
    {
      "message": "line 7: `benchmark:` becomes a declared path, but oxo-flow does not auto-populate benchmark files — the rule's command must write it"
    }
  ],
  "toml": "[workflow]\nname = \"bwa_mem_pipeline\"\n..."
}
```

> **下一步：** [从 Nextflow 或 Snakemake 迁移整个流水线](../how-to/migrate-from-nextflow-snakemake.md)
