# oxo-flow export-dsl {#oxo-flow-export-dsl}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/export-dsl/)

> **要迁移整条流水线？** `export-dsl` 是
> [`import`](import.md) 的反向通道：它将 oxo-flow 工作流交还给 Nextflow。
> 对于 CWL v1.2（仅限归档、具体工作流），请参见
> [`export-cwl`](export-cwl.md)。本页是命令参考；
> 子集契约与导入器一致。

将 `.oxoflow` 工作流导出回 **Nextflow DSL2 文档**，且限定在导入器所接受的同一确定性子集内。它是转译器的导出部分：一条往返通道，而非通用转换器。

## 用法 {#usage}

```
oxo-flow export-dsl [OPTIONS] <WORKFLOW>
```

## 描述 {#description}

`export-dsl` 读取引擎的**已解析工作流模型**（`WorkflowConfig`
及其 DAG），并生成一个 Nextflow DSL2 文档：按声明顺序为每条规则生成一个 `process` 块，
另加一个 `workflow { … }` 接线块。每个
生成的构造都经过选择，使得使用
`oxo-flow import --from nextflow` 重新导入该文档时能复现所声明的产物——对于
已测量的夹具语料库，往返结果是**字节级一致**的。

与导入器相同的诚实策略反向适用：

- **硬错误，绝不静默丢失。** 任何超出可往返
  子集的内容都会中止导出，并指出该构造（规则、字段或
  区段）。该门禁是穷尽式的：每条规则和整个文档
  都会对照已处理字段允许列表进行检查，因此没有
  DSL 等价物的模型字段绝不会被静默丢弃。
- **确定性。** 输出是已解析工作流的纯函数：
  规则按声明顺序生成，环境变量和映射经过
  排序，不含时间戳，也不进行哈希映射迭代。对同一工作流
  生成两次会得到字节级一致的文本。
- **无第二套表示。** 生成器复用引擎
  已经验证过的已解析模型；DAG 会先构建，因此循环工作流
  永远不会到达生成器，并且每个接线输入都会对照
  DAG 的边进行交叉检查。

## 导出内容 {#what-is-exported}

### 逐规则映射 {#per-rule-mapping}

| `.oxoflow` 构造 | 生成的 Nextflow DSL2 |
|---|---|
| `[[rules]] name`（小写标识符） | `process NAME` |
| `resources.threads`（当 ≠ 1 时） | `cpus N` |
| `resources.memory` / `time_limit` / `disk` / `partition` | `memory` / `time` / `disk` / `queue` 指令 |
| `environment.conda` / `docker` / `modules` | `conda` / `container` / `module` 指令（仅限一个后端——组合声明会报错，与 Nextflow 的优先级行为一致） |
| `envvars` | `env "NAME", "value"` 指令（已排序） |
| `scratch = true` | `scratch true` |
| `retries N`（当 > 0 时） | `maxRetries N` |
| `input = ["…"]` | `input:` 块，带有按位置排列的 `path in0`、`path in1`、… 通道 |
| `output = ["…"]` | `output:` 块，带有 `path("…")` 表达式 |
| `shell` | `script:` 块，正文原样保留 |
| `description` | DSL 注释（已清理） |

### 占位符映射 {#placeholder-mapping}

| 引擎占位符 | Nextflow 插值 |
|---|---|
| `{threads}` | `$task.cpus` |
| `{sample}` | `${meta.id}` |
| `{config.ext_args}` | `$task.ext.args` |
| `{input}`（单输入规则） | `$in0` |
| `{input[N]}` | `$inN` |

大写 shell 环境变量（`$PATH`）会原样传递——导入器也会将它们保留为 shell 环境变量。

### 接线 {#wiring}

`workflow { … }` 块按声明顺序为每条声明了输入的规则接线：

- 由另一条规则产生的输入模式 → `PRODUCER.out`；当
  生产者有多个输出时，导出器会为其输出附加确定性的
  按位置排列的发出标签（`o1`、`o2`、…），并接线
  `PRODUCER.out.oK`，以便重新导入时选择相同的输出；
- 源输入模式 → `Channel.fromPath("glob")`，其中恰好有一个
  `*` 代表 `{sample}`（导入器会将其映射回来）。

## 硬错误（不会写入任何内容） {#hard-errors-nothing-is-written}

- 没有 DSL 等价物的工作流或规则字段：`[engine]`、`[[values]]`、
  `[[pairs]]`、`references`、`cluster`、`webhook`，规则 `log`/`benchmark`/
  `temporary`/`when`/`priority`/`target`/`params`/`extends`，GPU 资源，
  venv/mamba/singularity/pixi 环境，以及所有其他未处理的键——
  每个错误都会指出该构造。
- 除 `ext_args` 之外的 `[config]` 键（只有 `$task.ext.args` 会通过导入器映射回来）。
  引擎注入的键（`samples_list`、
  `paired_pairs_count`、…）不在此检查范围内——它们由解析步骤
  添加，不属于编写面。
- 仅用于排序的 `depends_on`（该依赖不产生任何输入）：Nextflow
  接线馈送数据通道，因此该边无法在重新导入后保留。
- 不是小写 `[a-z_][a-z0-9_]*` 标识符的规则名称（导入器会将进程名转为小写——标识会漂移）。
- 非列表形式的 `input`/`output`（命名映射、目录输入）。
- 源输入模式包含除单个 `{sample}` 之外的通配符。
- 导入器拒绝或跳过的 shell 构造：非 shell 环境变量的 `$`
  插值、带索引的引用、`def` 前导、版本块、`Channel.*`、
  `{output}` 风格的占位符，以及会被导入器正文修剪去掉的首尾空白
  （多行正文末尾的换行符没有问题——这正是导入器自身序列化的内容）。字面
  反斜杠、美元符号和引号会被转义进生成的 Groovy 字符串，
  并在往返中保持字节级一致。
- `--format snakemake`（或任何其他目标）：导出器仅覆盖 Nextflow
  DSL2——它会拒绝而不是猜测。另有独立的 CWL v1.2 导出
  （[`export-cwl`](export-cwl.md)，归档子集）；WDL 导出
  仍不在范围内。

## 确定性与往返保真度 {#determinism-and-round-trip-fidelity}

同一工作流的两次导出是字节级一致的（由测试固定）。夹具语料库的往返结果在 `tests/transpile_roundtrip.rs` 中测量：在
27 个 `tests/fixtures/import/**` 夹具中，19 个被导入器拒绝
（没有可导出的已解析模型），**5** 个被接受的夹具可导出并**字节级一致地**重新导入
（4 个被接受的 Nextflow 夹具加上 Snakemake
夹具 `training_faidx.ok.smk`，其导入模型不包含任何
不可导出的字段），而声明了
`[wildcard_constraints]`、规则 `benchmark` 或规则 `log` 的 3 个被接受的 Snakemake 夹具会被拒绝，并指出
这些构造（Nextflow 没有等价物来表示 Snakemake 导入在那里生成的内容）。

`[types.*]` 契约和逐规则 `types` 不会被生成（Nextflow 没有
等价物）；导入器会在重新导入时通过工具名/IO 推断重新推导它们，
因此机器导入的工作流会带回相同的契约。偏离该推断的
手写契约不会原样保留——导出会对此发出警告。

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `-o, --output <FILE>` | 将 DSL 写入文件（省略时打印到 stdout）。拒绝覆盖现有文件——与 `import` 相同的“生成器绝不覆盖”约定 |
| `--format <FORMAT>` | 目标格式；`nextflow`（默认）是唯一已实现的目标——其他任何值都会被按名称拒绝 |
| `-v, --verbose` | 启用详细（调试级别）日志记录 |
| `--quiet` | 抑制信息性输出 |
| `--no-color` | 禁用彩色输出 |
| `--json` | 将机器可读的 JSON 输出到 stdout |

## JSON 输出 {#json-output}

使用 `--json` 时，会在 stdout 上生成一个机器可读文档（沿用
`import --json` 的先例）：

```json
{
  "tool": "oxo-flow export-dsl",
  "workflow": "pipeline.oxoflow",
  "format": "nextflow",
  "accepted": true,
  "warnings": [],
  "dsl": "process demo {\n    ..."
}
```

- `accepted` — 当警告列表为空时为 `true`（警告表示可存续的细微差异，例如重新推导的 `types` 契约）；硬性不兼容则会以指出构造的错误中止命令。
- 该文档是字节稳定的：同一工作流的两次导出会生成相同的 JSON。
- 使用 `-o` 时，文件会完全按照人类可读路径中的方式写入，并且仍会生成该文档。

## 示例 {#examples}

```bash
# Round-trip a workflow to Nextflow on stdout
oxo-flow export-dsl workflow.oxoflow

# Write a .nf file for a Nextflow project
oxo-flow export-dsl workflow.oxoflow -o nextflow/main.nf

# Machine-readable export report
oxo-flow export-dsl workflow.oxoflow --json
```

## 说明 {#notes}

- 导出器是原型级的，且刻意保持狭窄：仅支持一个方向
  （`.oxoflow` → Nextflow DSL2），且限定在导入器记录的范围内。
  Snakemake 导出不存在——请求它会触发硬错误，而不是
  尽力而为的转换。
- 工作流名称、版本和声明的 `sample_pattern` 会作为 DSL
  注释传递：导入器会从接线中重新推导名称（`<first-rule>_pipeline`）、
  版本（`0.1.0`）和样本模式，因此它们
  只是上下文，而非断言。

## 另请参见 {#see-also}

- [oxo-flow import](import.md) — 正向方向；记录的
  子集契约位于此处
- [LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)
