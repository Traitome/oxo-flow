# oxo-flow export-cwl {#oxo-flow-export-cwl}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/export-cwl/)

> **归档互操作，而非迁移通道。** CWL 导出是第三个导出器（与 [`export-dsl`](export-dsl.md) 和容器 [`export`](export.md) 并列）。其价值在于归档和临床审查：一份冻结的 CWL v1.2 文档，记录一个具体 oxo-flow 工作流所声明的全部内容。导入则是另一回事：`.oxoflow` → CWL 导出存在，CWL → `.oxoflow` 导入不存在（见 [LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)）。

将一个**具体**的 `.oxoflow` 工作流导出为一份 **CWL v1.2** 文档：一个 `Workflow` 骨架，加上每条规则一个 `CommandLineTool`，打包在单个 `$graph` 中。导出无法忠实承载的每个构造都会成为硬错误，并指名该构造——导出器从不静默丢弃指令，也从不猜测。

## 用法 {#usage}

```
oxo-flow export-cwl [OPTIONS] <WORKFLOW>
```

## 范围：仅限具体工作流 {#scope-concrete-workflows-only}

按实例的扇出超出静态导出的范围，因此导出器面向具体的、非扇出的工作流。任何输入/输出模式中的引擎通配符（`{sample}`、`{chr}`、`{meta.<column>}`、……）都会被拒绝，`sample_pattern`、`[[pairs]]`、`[[values]]`、`[[sample_groups]]`、`[[include]]`、`output_pattern` 发现、`when` 门控、`scatter` 和 `transform` 也会被拒绝。由具体规则构成的普通 DAG 可以导出。

该导出也是一种**归档投影，而非执行契约**。生成的文档携带所声明的命令、I/O 形态、环境和资源，但不携带引擎的运行时语义（环境变量允许列表、临时工作目录、`set -euo pipefail`）。请将输出视为工作流所声明内容的记录，而不是可直接替换的引擎。

## 描述 {#description}

`export-cwl` 读取引擎解析后的工作流模型（`WorkflowConfig` 及其 DAG），并生成一份确定性文档：

- `$graph` 的第一个节点是 `Workflow` 骨架（id 为 `main`）——执行器为 `$graph` 文档选取的根节点；
- 随后按声明顺序为每条规则生成一个 `CommandLineTool`，其 id = 规则名；
- 消费另一条规则输出的规则，通过工作流的步骤 `in`/`source` 链接进行连接（`run` 引用使用 `#id` 片段形式，该形式在同一个 `$graph` 内解析）。

在渲染之前，`[defaults]` 会通过引擎自身的 `apply_defaults` 折叠到规则上（即运行路径所执行的、文档中记载的 `env_group` → 内联 → `[defaults]` 优先级）。因此，导出所映射——或拒绝——的是每条规则的有效声明。

与 [`import`](import.md) 和 [`export-dsl`](export-dsl.md) 相同的诚实策略同样适用：

- **硬错误，绝不静默丢失。** 每次拒绝都会指明该构造；当编写文档能够定位时，也会指明其源代码行。该门控在构造上就是穷尽的：每条规则和整个文档都会对照已处理字段的允许列表进行检查，因此没有 CWL 等价物的模型字段绝不会被静默丢弃。
- **确定性。** 输出是解析后工作流的纯函数：工具按声明顺序输出，id 和映射经过排序，需求顺序固定，不含时间戳。两次导出逐字节相同。
- **没有第二套表示。** 内存大小通过调度器自身的 `parse_memory_mb`，线程数通过引擎的 `effective_threads`，`[defaults]` 通过 `apply_defaults`。

## 导出内容 {#what-is-exported}

### 逐规则映射 {#per-rule-mapping}

| `.oxoflow` 构造 | 生成的 CWL v1.2 |
|---|---|
| `[[rules]] name`（CWL 标识符） | 一个 `CommandLineTool` 节点（`id` = 规则名）+ 一个工作流步骤 |
| `resources.threads`（有效值，当 ≠ 1 时） | `ResourceRequirement.coresMin` |
| `resources.memory`（有效值） | `ResourceRequirement.ramMin`（MiB——引擎的 `M` 值是以 1024 为基数的 MB，因此映射是精确的） |
| `environment.docker` | `requirements` 条目 `DockerRequirement`，带有 `dockerPull` |
| `envvars` | `EnvVarRequirement.envDef`（按名称排序） |
| `description` | `doc` |
| `input = ["…"]`（具体路径） | 工具输入 `in0`、`in1`、……（属于 `type: File`） |
| `output = ["…"]` | 工具输出 `out0`、`out1`、……（属于 `type: File`），带有 `outputBinding.glob` |
| `shell` | `arguments`，带有一个 `valueFrom` 绑定，在 `ShellCommandRequirement` 下将命令作为单个 shell 字符串携带，并显式指定 `shellQuote: false`。裸字符串参数会被 shell 引用为单个词（CWL 默认行为），因此会以单个命令名到达 `sh -c` |
| 工作流级源输入（没有规则产生的模式） | 骨架 `inputs`（属于 `type: File`）；声明的模式随每个输入的 `doc` 传递 |
| 末端输出（没有规则消费的模式） | 骨架 `outputs`，带有 `outputSource: <step>/out<N>` |
| 带有父目录的输出路径 | 一个 `InitialWorkDirRequirement` 条目，预先创建该目录（引擎通过 `create_rule_dir` 预先创建输出父目录；空 Directory 条目在 `InlineJavascriptRequirement` 下使用导出器自己的内联表达式） |

输出模式中的 glob 语法（`out/*.txt`）是字面 CWL glob 语法，会原样传递到 `outputBinding`。任何模式中的引擎通配符都属于扇出，会被拒绝。命令体在 `ShellCommandRequirement`（`sh -c`）下作为 `valueFrom` 绑定发出，并显式指定 `shellQuote: false`——这与 oxo-flow 规则 shell 具有相同的执行模型——因此 `>` 重定向和大写环境变量引用（`$PATH`）都能保持忠实。（裸 `arguments` 字符串会被 shell 引用为单个词：这正是促使采用显式绑定的、审查者可见的失败。端到端探针会在 `cwltool` 下运行导出的两步文档，并针对这一类 bug 断言生成的产物。）

### 占位符映射 {#placeholder-mapping}

| 引擎占位符 | 生成的 CWL |
|---|---|
| `{input}`（单输入规则） | `$(inputs.in0.path)` |
| `{input[N]}` | `$(inputs.inN.path)` |
| `{output}` / `{output[N]}`（裸形式的单输出规则） | 声明的字面路径——与输出绑定所 glob 的路径相同 |
| `{threads}` / `{effective_threads}` | `$(runtime.cores)` |
| `{effective_memory_mb}` | `$(runtime.ram)` |
| `{config.key}` | 声明的 `[config]` 值，作为字面量固化 |

没有被任何占位符消费的 `[config]` 键会被拒绝：生成的文档没有参数表面来承载它们（引擎注入的键除外——它们不属于编写表面）。

## 硬错误（不写入任何内容） {#hard-errors-nothing-is-written}

- **docker 以外的环境后端。** 只有 docker 镜像规范能够忠实映射（`DockerRequirement.dockerPull`）。conda/mamba/pixi 没有可固定环境的 CWL 需求，singularity/venv/modules 也没有忠实的承载方式——因此全部拒绝，绝不用提示来近似。
- **没有 CWL 对应物的指令。** 规则 `log`、`benchmark`、`when`、`params`、`retries`、`retry_delay`，钩子（`pre_exec`、`on_success`、`on_failure`），`group`、`priority`、`target`、`localrule`、`optional`、`required = false`、`temporary`/`temp_output`/`protected_output`、`scratch`、`ancient`、`tags`、`report`、`script`（脚本文件不会内联）、`output_pattern`、`scatter`、`transform`、`input_groups`、`expand_inputs`、`checkpoint`、`extends`——每个错误都会指明该字段。
- **超出 cores 和 ram 的资源。** `gpu`/`gpu_spec`、`disk`、`time_limit`、`partition`、`groups` 以及 NUMA 选项没有核心 CWL v1.2 需求，因此拒绝而不是近似。
- **工作流级区段。** `[engine]`、`[metadata]`（内联行）、`metadata_schema`、`sample_pattern`、`wildcard_constraints`、`[[values]]`、`[[pairs]]`、`[[sample_groups]]`、`[[include]]`、`[[references]]`、`reference_dir`、`[resource_groups]`、`[citation]`、`[webhook]`、`[cluster]`、`[resource_budget]`、`[report]`、`[plugins]`、`[[reference_db]]`，以及每个 `[workflow]` 键，但 `name`/`version`/`description` 除外——每个错误都会指明该区段。
- **`[defaults] shell_prelude`。** 引擎的默认值折叠不会将前置内容带到规则上，因此允许它会静默丢弃每条规则的前置内容；即使序列化后的 `[defaults]` 表将其隐藏，它也会被拒绝。
- **扇出构造。** 模式中的引擎通配符、`sample_pattern`、`scatter`、`transform`、pairs/values/sample-group 表——按实例展开超出静态导出的范围。
- **超出单个单次调用命令的 shell 构造。** 管道（`|`）、`&&`、`||`、`;`、命令替换（`$(…)`、反引号）、shell 参数展开（`${…}`——它与 CWL 表达式语法冲突），以及输入重定向/heredoc（`<`）全部拒绝。扫描是文本式的，而非引号感知的：引号字符串内的元字符也会被拒绝，以保持失败关闭的方向。
- **无法承载的连接关系。** 仅用于排序的 `depends_on`（CWL 步骤仅通过数据链接连接）、两条规则产生同一个输出模式（连接关系会有歧义）、非列表形式的 `input`/`output`、glob 输入、不是 `[A-Za-z_][A-Za-z0-9_]*` 标识符的规则名，或与骨架的 `main` id 冲突的规则名。
- **无法渲染的配置值。** 声明值为表或数组的 `{config.key}` 没有命令文本渲染；没有声明值的 `{config.key}` 会被拒绝。
- **敏感配置值。** 被消费的 `[config]` 键若以行内 `sensitive = true` 形式声明，则会被拒绝：导出会将消费的值以明文固化到文档中，而敏感键的存在正是为了确保其值永远不会落入存储的产物中。拒绝信息绝不会回显该值。

`[types.*]` 目录和逐规则的 `types` 契约**不是**错误，而是醒目的警告：CWL 没有 BioTypes 对应物，猜测 EDAM 格式 IRI 只会是猜测。

## 验证 {#validation}

生成的文档可在 `cwltool --validate` 下解析。当 `cwltool`（一个 `pip install`）可用时，会进行实际验证：探测测试 `tests/cwl_export_cwltool.rs` 会运行它并记录结果；当 `cwltool` 缺失时，会跳过并记录原因（与导入执行等价性测试框架相同的“引擎缺失”约定）。验证固定文档结构；它不会执行工具。

## 确定性 {#determinism}

同一工作流的两次导出在字节级完全一致（由库和 CLI 两个层面的测试固定）。生成的 YAML 会为任何不是普通标识符形态标量的内容加引号——这是生成 YAML 时的保守方向。

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `<WORKFLOW>` | `.oxoflow` 工作流文件的路径 |
| `-o, --output <FILE>` | 将 CWL 文档写入文件（省略时打印到 stdout）。拒绝覆盖现有文件——与 `export-dsl` 相同的“生成器绝不覆盖”约定 |
| `-v, --verbose` | 启用详细（调试级别）日志记录 |
| `--quiet` | 抑制非必要输出 |
| `--no-color` | 禁用彩色输出 |
| `--json` | 将机器可读的 JSON 输出到 stdout |

## JSON 输出 {#json-output}

使用 `--json` 时，会在 stdout 上输出一份机器可读文档（沿用 `export-dsl --json` 的先例）：

```json
{
  "tool": "oxo-flow export-cwl",
  "workflow": "pipeline.oxoflow",
  "format": "cwl",
  "accepted": true,
  "warnings": [],
  "cwl": "### Exported from oxo-flow by `oxo-flow export-cwl`.\n..."
}
```

- `accepted` — 当 warnings 列表为空时为 `true`（警告表示非致命的细微差异，例如被丢弃的 `types` 契约）；硬性不兼容则会改为以具名构造错误中止命令。
- 文档在字节级稳定：同一工作流的两次导出会输出完全相同的 JSON。
- 使用 `-o` 时，文件会与面向人的路径完全一致地写入，且文档仍会输出。

## 示例 {#examples}

```bash
# Export a concrete workflow to CWL on stdout
oxo-flow export-cwl workflow.oxoflow

# Write a .cwl file for an archive
oxo-flow export-cwl workflow.oxoflow -o archive/workflow.cwl

# Validate the emitted document (cwltool via pip)
cwltool --validate archive/workflow.cwl

# Machine-readable export report
oxo-flow export-cwl workflow.oxoflow --json
```

## 说明 {#notes}

- 该导出器有意保持范围狭窄，仅支持一个方向（`.oxoflow` → CWL v1.2），覆盖此处记录的具体子集。CWL 导入不存在，WDL 导入/导出也不存在——请求这些功能会得到硬错误，而不是尽力而为的转换。
- 为什么以规则为单位？一个 CWL `CommandLineTool` 是单个 oxo-flow 规则最如实的单元：一条命令、声明的输入/输出、一个环境。规则级文档无法表达的工作流内容会放在骨架中；而两者都无法表达的内容会在导出时被拒绝。

## 另请参阅 {#see-also}

- [oxo-flow export-dsl](export-dsl.md) — Nextflow DSL2 导出通道（往返子集）
- [oxo-flow import](import.md) — Nextflow/Snakemake 导入子集；同样采用失败关闭原则
- [oxo-flow export](export.md) — 容器打包
- [LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)
